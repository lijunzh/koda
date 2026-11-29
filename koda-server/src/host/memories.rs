//! Extraction, the first phase of the background memory pipeline: one
//! model call per past session, whose answer, a summary of the session,
//! is stored for a later consolidation. Codex's memories v2 is the model
//! (`codex-rs/memories/write/src/{start,phase1}.rs`, started from
//! `app-server`'s turn requests); Koda follows it except where this says
//! otherwise.
//!
//! Three crates share the work. `koda_state::memories` holds what was
//! extracted and the jobs' claims, in a SQLite file of its own;
//! `koda_core::memory::extraction` turns a session's rows into the request
//! and reads the answer; this module decides when a pass runs and runs it.
//!
//! **When.** After a user's message starts a new turn in a session a
//! person attends ([`crate::session::starts_memory_pass`]), with
//! `[memories] generate_memories` on. It is off by default, and then
//! nothing here runs and nothing is written. A `koda exec` run starts
//! none, where Codex's does: a script's or an eval's run spends no model
//! call on memory.
//!
//! **On a remote provider** the pass starts at once, beside the turn, as
//! Codex's does: one pass a turn.
//!
//! **On a local model** it doesn't, which is Koda's own: a local server
//! answers one request at a time, so a pass beside the turn would keep
//! the user waiting and put its prompt in place of the session's in the
//! server's cache. The pass waits until no turn has run in this host for
//! `[memories] local_idle_minutes` (15). Then the model is free, and that
//! is what the rule is for, so passes run back to back for as long as the
//! host stays quiet and each settles at least one session: a night
//! without turns takes every session that is due, two at a time, not two
//! in all. The run of passes ends when one claims nothing; it also ends
//! when one settles nothing (every session it claimed failed or was given
//! back), so a server that is down isn't asked in a loop. A turn that
//! starts stops the pass at once: the sessions it had claimed are given
//! back unfinished, with their tries, and the rest waits for the next
//! quiet stretch. It is the brief draft's rule
//! ([`super::confidential_brief`]) with a longer wait, told of turns the
//! same way ([`crate::session::TurnWatch`]).
//!
//! **A pass**, in Codex's order with one step added: the rows of
//! sessions deleted or marked confidential since are swept (Koda's step,
//! for a cleanup a crash cut short), and rows unused for too long are
//! pruned; the sessions due are claimed in the store, so several Kodas on
//! one store never extract the same session twice; then each claimed
//! session is rendered ([`crate::session_text`]), cut to the model's
//! window with the user's words first, redacted, and sent with the
//! extraction prompt as one request with no tools, its answer held to a
//! JSON schema, at low reasoning effort where a turn would send an effort
//! ([`effort_for`]). On a local model each session is claimed as
//! its request is about to be made, so its lease starts with it. The
//! answer is redacted again and stored; an empty one stores nothing and
//! settles the session until it changes; a failure is retried an hour
//! later, three times at most.
//!
//! **What is never extracted:** a confidential session, on any model. Its
//! summary would be consolidated into what every later session is given,
//! remote ones among them. The claim reads the mark before it commits, the
//! mark is read again before the request is built and again as the answer
//! is stored, and marking a session deletes its summary and its job
//! (`koda_state::memories` says how that holds across two files).
//!
//! **Then consolidation.** When a pass has no more to extract, what is
//! stored is consolidated, if a consolidation is due
//! ([`super::consolidation`]), as Codex's phase 2 follows its phase 1
//! whatever that claimed. On a remote provider that is beside the turn. On
//! a local model it is still the quiet host's time, in the pass's own
//! task, so a turn that starts stops the agent as it stops a request: the
//! job is given back, nothing is published, and the pass waits for the
//! next quiet stretch.
//!
//! [`Host::extract_memories_now`] runs one pass on demand, without the
//! waits.

use std::collections::HashMap;
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::StreamExt as _;
use koda_core::config::KodaConfig;
use koda_core::memory::extraction::{self, Evidence, EvidenceKind, StageOneOutput};
use koda_core::providers::{ChatMessage, LlmProvider, StreamChunk, TokenUsage};
use koda_protocol::item::{Item, MessagePhase, ToolCallStatus, TurnItem};
use koda_protocol::session::SessionStatus;
use koda_protocol::turn::Turn;
use koda_state::memories::{Stage1ClaimParams, Stage1JobClaim};
use koda_state::session_store::{SessionStore as _, source};
use tokio_util::sync::CancellationToken;

use super::Host;
use super::consolidation::Consolidation;
use crate::session_text::RowKind;

/// How long a claim on a session holds: Codex's.
const JOB_LEASE_SECONDS: i64 = 3_600;

/// How long a failed session waits for its next try: Codex's.
const JOB_RETRY_DELAY_SECONDS: i64 = 3_600;

/// The most sessions a pass looks at: Codex's.
const SESSION_SCAN_LIMIT: usize = 5_000;

/// The most stale rows a pass prunes: Codex's.
const PRUNE_BATCH_SIZE: usize = 200;

/// How many sessions a pass on a remote provider extracts at once:
/// Codex's. On a local model it is one.
const CONCURRENCY_LIMIT: usize = 8;

/// The reasoning effort extraction asks for: Codex's.
const REASONING_EFFORT: &str = "low";

/// The most the extraction model may write, its thinking included. A
/// summary is cut to 9,000 bytes, so this is room to think, not to write.
const MAX_REPLY_TOKENS: u32 = 16_384;

/// How long one session's request may take, well inside its lease. A
/// server that never answers would otherwise hold the host's one pass
/// for good. At the limit the request is ended ([`ask`]), not left for
/// the server to finish.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// The sessions extracted from: a person's own, as Codex's interactive
/// sources. A `koda exec` run's and a sub-agent's are not.
const INTERACTIVE_SOURCES: [&str; 2] = [source::CLI, source::APP_SERVER];

/// What one pass did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PassStats {
    /// Sessions claimed.
    pub claimed: usize,
    /// Of those, the ones whose summary was stored.
    pub stored: usize,
    /// The ones the model found nothing worth keeping in.
    pub empty: usize,
    /// The ones that failed, to be tried again later.
    pub failed: usize,
    /// The ones given back because the pass was stopped, or dropped
    /// because the session was deleted or marked confidential meanwhile.
    pub released: usize,
}

/// What came of one claimed session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JobOutcome {
    Stored,
    Empty,
    Failed,
    Released,
}

/// A pass someone asked for: the session whose turn asked, and what it
/// runs with.
struct Asked {
    session_id: String,
    config: KodaConfig,
}

/// The pass that is running.
struct Running {
    /// Which one, so an earlier pass's end doesn't clear a later one.
    run: u64,
    /// It runs on a local model: a turn that starts stops it.
    local: bool,
    cancel: CancellationToken,
}

struct State {
    running: Option<Running>,
    runs: u64,
    /// How many passes the host has started by itself.
    passes: u64,
    /// A pass asked for on a local model, waiting for the host to have
    /// been without a turn long enough. A later ask replaces it.
    waiting: Option<Asked>,
    /// Counts that time down since the last turn ended.
    timer: Option<tokio::task::AbortHandle>,
    /// How many turns have started. A timer keeps the count it was armed
    /// at, and one that fires after another turn has started does
    /// nothing: stopping a timer's task doesn't stop one already past its
    /// sleep, and a turn that is starting isn't yet a turn that runs.
    turns_started: u64,
    /// What came of each consolidation a pass tried, for a test.
    #[cfg(test)]
    consolidations: Vec<Consolidation>,
    /// In place of the config's `local_idle`, for a test.
    #[cfg(test)]
    local_idle: Option<Duration>,
    /// In place of [`REQUEST_TIMEOUT`], for a test.
    #[cfg(test)]
    request_timeout: Option<Duration>,
}

/// The host's memory passes: the one that may run, and the one waiting
/// for a local model to be free.
pub(super) struct Memories {
    state: std::sync::Mutex<State>,
}

impl Default for Memories {
    fn default() -> Self {
        Self {
            state: std::sync::Mutex::new(State {
                running: None,
                runs: 0,
                passes: 0,
                waiting: None,
                timer: None,
                turns_started: 0,
                #[cfg(test)]
                consolidations: Vec::new(),
                #[cfg(test)]
                local_idle: None,
                #[cfg(test)]
                request_timeout: None,
            }),
        }
    }
}

impl Memories {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How long one session's request may take.
    fn request_timeout(&self) -> Duration {
        #[cfg(test)]
        if let Some(timeout) = self.lock().request_timeout {
            return timeout;
        }
        REQUEST_TIMEOUT
    }

    /// Stop everything, as the host stops: a job in flight is given back.
    pub(super) fn stop(&self) {
        let mut state = self.lock();
        state.waiting = None;
        if let Some(timer) = state.timer.take() {
            timer.abort();
        }
        if let Some(running) = &state.running {
            running.cancel.cancel();
        }
    }
}

#[cfg(test)]
impl Memories {
    /// Wait `idle`, not the config's minutes, before a pass on a local
    /// model.
    pub(super) fn set_local_idle(&self, idle: Duration) {
        self.lock().local_idle = Some(idle);
    }

    /// Give a session's request `timeout`, not thirty minutes.
    pub(super) fn set_request_timeout(&self, timeout: Duration) {
        self.lock().request_timeout = Some(timeout);
    }

    /// How many passes the host has started by itself.
    pub(super) fn passes(&self) -> u64 {
        self.lock().passes
    }

    /// What came of each consolidation a pass tried, in order.
    pub(super) fn consolidations(&self) -> Vec<Consolidation> {
        self.lock().consolidations.clone()
    }

    /// How many turns the host has heard start.
    pub(super) fn turns_started(&self) -> u64 {
        self.lock().turns_started
    }

    pub(super) fn is_running(&self) -> bool {
        self.lock().running.is_some()
    }

    pub(super) fn is_waiting(&self) -> bool {
        self.lock().waiting.is_some()
    }
}

/// Clears [`State::running`] when its pass ends, however it ends.
struct Finished {
    host: Arc<Host>,
    run: u64,
}

impl Drop for Finished {
    fn drop(&mut self) {
        let mut state = self.host.memories.lock();
        if state
            .running
            .as_ref()
            .is_some_and(|running| running.run == self.run)
        {
            state.running = None;
        }
    }
}

/// What a pass asks its model with.
struct Extraction {
    provider: Box<dyn LlmProvider + Send + Sync>,
    settings: koda_core::config::ModelSettings,
    /// How many tokens of a session's rows the model is given.
    token_limit: usize,
    /// How many sessions are asked about at once.
    concurrency: usize,
}

fn runs_locally(config: &KodaConfig) -> bool {
    config.provider_type.runs_locally(Some(&config.base_url))
}

/// A pass entered as the host's running one, to be put on its task once
/// the state's lock is released: the task's future clears the running
/// pass when it is dropped ([`Finished`]), which takes that lock, and a
/// runtime that is shutting down drops a future inside `spawn`.
struct PassStart {
    host: Arc<Host>,
    asked: Asked,
    local: bool,
    run: u64,
    cancel: CancellationToken,
}

impl PassStart {
    /// Run the pass on a task of its own. On a local model the task runs
    /// pass after pass while each settles at least one session and no
    /// turn starts.
    fn spawn(self) {
        let Self {
            host,
            asked,
            local,
            run,
            cancel,
        } = self;
        // Made here, so it is dropped with the task even if the task is
        // stopped before it first runs.
        let finished = Finished {
            host: Arc::clone(&host),
            run,
        };
        tokio::spawn(async move {
            let current = Some(asked.session_id.as_str());
            loop {
                let stats = host
                    .extract_pass(&asked.config, current, false, &cancel)
                    .await;
                // Stopped by a turn (or by the host stopping): on a local
                // model, what is left waits for the next quiet stretch.
                if cancel.is_cancelled() {
                    if local {
                        host.memories.lock().waiting.get_or_insert(asked);
                    }
                    break;
                }
                // The host is still quiet, so the model is free: go on
                // while passes settle sessions. One that claimed nothing
                // has nothing left to do, and one whose sessions all
                // failed or were given back must not be run in a loop.
                // On a remote provider, one pass a turn, as Codex's.
                if local && stats.stored + stats.empty > 0 {
                    host.memories.lock().passes += 1;
                    continue;
                }
                // Extraction is done for now: consolidate what is stored,
                // if a consolidation is due, as Codex's phase 2 follows
                // its phase 1 whatever that claimed. On a local model the
                // host is still quiet, and a turn that starts stops it
                // like a pass: it waits for the next quiet stretch.
                let outcome = host.consolidate(&asked.config, false, &cancel).await;
                #[cfg(test)]
                host.memories.lock().consolidations.push(outcome.clone());
                if local && outcome == Consolidation::Stopped {
                    host.memories.lock().waiting.get_or_insert(asked);
                }
                break;
            }
            // No longer the running pass. If one waits for a local model
            // (this one, stopped by a turn that has ended since, or one
            // that came while this ran), nothing else may count its quiet
            // time: do, unless a timer already does.
            drop(finished);
            host.arm_quiet_timer(false);
        });
    }
}

impl Host {
    /// A user's message started a turn in `session_id`
    /// ([`crate::session::TurnWatch::user_turn`]): start a pass beside it
    /// on a remote provider, or note that one is wanted on a local model,
    /// for when the host has been quiet long enough.
    pub(super) fn memory_pass_asked(&self, session_id: &str, config: &KodaConfig) {
        if !config.memories.generate_memories {
            return;
        }
        let asked = Asked {
            session_id: session_id.to_string(),
            config: config.clone(),
        };
        let start = {
            let mut state = self.memories.lock();
            if runs_locally(config) {
                state.waiting = Some(asked);
                None
            } else {
                self.begin_pass(&mut state, asked, false)
            }
        };
        if let Some(start) = start {
            start.spawn();
        }
    }

    /// A turn is starting: the wait for a quiet host starts over when it
    /// ends, and a pass on a local model stops.
    pub(super) fn memory_pass_makes_way(&self) {
        let mut state = self.memories.lock();
        state.turns_started += 1;
        if let Some(timer) = state.timer.take() {
            timer.abort();
        }
        if let Some(running) = &state.running
            && running.local
        {
            running.cancel.cancel();
        }
    }

    /// A turn has ended: if a pass is waiting for a local model, count
    /// the quiet time from now.
    pub(super) fn memory_pass_after_turn(&self) {
        self.arm_quiet_timer(true);
    }

    /// Count the quiet time from now, if a pass is waiting for a local
    /// model. `restart` starts a count that is running over again, as a
    /// turn's end does; without it a running count is left to finish.
    fn arm_quiet_timer(&self, restart: bool) {
        let mut state = self.memories.lock();
        let Some(asked) = &state.waiting else {
            return;
        };
        if state.timer.is_some() && !restart {
            return;
        }
        let idle = asked.config.memories.local_idle;
        #[cfg(test)]
        let idle = state.local_idle.unwrap_or(idle);
        let Some(host) = self.me.upgrade() else {
            return;
        };
        if let Some(timer) = state.timer.take() {
            timer.abort();
        }
        let armed_at = state.turns_started;
        let timer = tokio::spawn(async move {
            tokio::time::sleep(idle).await;
            host.memory_pass_when_quiet(armed_at);
        });
        state.timer = Some(timer.abort_handle());
    }

    /// The quiet time counted since `armed_at` turns had started is over:
    /// start the waiting pass. Not if a turn has started since, even one
    /// that isn't running yet: its start is what stops this timer, and a
    /// timer past its sleep can't be stopped. Not if a turn is running
    /// after all (another session's, whose end counts the time again).
    /// Decided under one lock with [`Self::memory_pass_makes_way`], so a
    /// turn that starts finds either this timer or the pass.
    fn memory_pass_when_quiet(&self, armed_at: u64) {
        let start = {
            let mut state = self.memories.lock();
            if state.turns_started != armed_at {
                return;
            }
            state.timer = None;
            if self.any_turn_running() {
                return;
            }
            let waiting = state.waiting.take();
            waiting.and_then(|asked| self.begin_pass(&mut state, asked, true))
        };
        if let Some(start) = start {
            start.spawn();
        }
    }

    /// Whether a session open here has a turn running.
    fn any_turn_running(&self) -> bool {
        let statuses = self.context.statuses.lock();
        let statuses = statuses.unwrap_or_else(PoisonError::into_inner);
        statuses
            .values()
            .any(|status| matches!(status, SessionStatus::Active { .. }))
    }

    /// Enter `asked`'s pass as the running one, unless one is running:
    /// the host runs one at a time. The caller starts it
    /// ([`PassStart::spawn`]) once it has let go of `state`. A pass on a
    /// local model that can't start goes back to waiting; the running
    /// pass's end counts its quiet time.
    fn begin_pass(&self, state: &mut State, asked: Asked, local: bool) -> Option<PassStart> {
        if state.running.is_some() {
            if local {
                state.waiting.get_or_insert(asked);
            }
            return None;
        }
        let host = self.me.upgrade()?;
        state.runs += 1;
        state.passes += 1;
        let run = state.runs;
        let cancel = CancellationToken::new();
        state.running = Some(Running {
            run,
            local,
            cancel: cancel.clone(),
        });
        Some(PassStart {
            host,
            asked,
            local,
            run,
            cancel,
        })
    }

    /// Run one pass now with `config`, whatever model it names and
    /// however recently the sessions were used: for a caller that wants
    /// memory built from the sessions there are, such as an eval over
    /// seeded ones. Everything else holds as in a scheduled pass: nothing
    /// runs with `generate_memories` off, and which sessions count, their
    /// age and the pass's number are the config's. `current` is left out,
    /// as the session whose turn starts a scheduled pass is.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "no request reaches it yet: the change that adds memory's controls exposes it"
        )
    )]
    pub(crate) async fn extract_memories_now(
        &self,
        config: &KodaConfig,
        current: Option<&str>,
    ) -> PassStats {
        self.extract_pass(config, current, true, &CancellationToken::new())
            .await
    }

    /// One pass: prune, claim, extract. `on_demand` takes sessions
    /// however recently they were used. `cancel` stops it: a session being
    /// asked about is given back, and the ones not yet started too.
    async fn extract_pass(
        &self,
        config: &KodaConfig,
        current: Option<&str>,
        on_demand: bool,
        cancel: &CancellationToken,
    ) -> PassStats {
        let memories = &config.memories;
        let mut stats = PassStats::default();
        if !memories.generate_memories {
            return stats;
        }
        let store = self.context.db.memories();
        // Free, so both come first, as Codex prunes first. Rows of a
        // session deleted or marked confidential whose cleanup never ran:
        // the store is a file of its own, so no transaction ties the two.
        match store.forget_stale_sessions().await {
            Ok(0) => {}
            Ok(swept) => tracing::info!(
                "memory: removed the rows of {swept} deleted or confidential session(s)"
            ),
            Err(e) => tracing::warn!("memory: couldn't sweep stale sessions' rows: {e:#}"),
        }
        match store
            .prune_stage1_outputs_for_retention(memories.max_unused_days, PRUNE_BATCH_SIZE)
            .await
        {
            Ok(0) => {}
            Ok(pruned) => tracing::info!("memory: pruned {pruned} unused session summaries"),
            Err(e) => tracing::warn!("memory: couldn't prune unused session summaries: {e:#}"),
        }
        // Before anything is claimed: a model that can't be used is the
        // config's fault, and no session should lose a try to it.
        let model = match extraction_model(config).await {
            Ok(model) => model,
            Err(why) => {
                tracing::warn!("memory: no extraction model, so no pass: {why}");
                return stats;
            }
        };
        let local = runs_locally(config);
        let per_pass = memories.max_sessions_per_startup;
        let params = Stage1ClaimParams {
            scan_limit: SESSION_SCAN_LIMIT,
            // On a local model a session is claimed as its request is
            // about to be made, so its lease starts with it: claimed
            // together and asked one at a time, the last would be an
            // hour into its lease before its turn came.
            max_claimed: if local { 1 } else { per_pass },
            max_running: per_pass,
            max_age_days: memories.max_session_age_days,
            min_idle_hours: if on_demand {
                0
            } else {
                memories.min_session_idle_hours
            },
            allowed_sources: &INTERACTIVE_SOURCES,
            lease_seconds: JOB_LEASE_SECONDS,
        };
        let worker = current.unwrap_or("on-demand");
        let mut extraction: Option<Extraction> = None;
        // One round on a remote provider, whose sessions are asked about
        // together, as in Codex; on a local model a round a session, up
        // to the pass's number.
        let rounds = if local { per_pass } else { 1 };
        for _ in 0..rounds {
            if cancel.is_cancelled() {
                break;
            }
            let claims = match store.claim_stage1_jobs(current, worker, params).await {
                Ok(claims) => claims,
                Err(e) => {
                    tracing::warn!("memory: couldn't claim sessions to extract from: {e:#}");
                    break;
                }
            };
            if claims.is_empty() {
                break;
            }
            stats.claimed += claims.len();
            let extraction = match &extraction {
                Some(extraction) => extraction,
                None => extraction.insert(extraction_for(config, model.clone()).await),
            };
            let outcomes: Vec<JobOutcome> = futures_util::stream::iter(claims)
                .map(|claim| self.extract_session(extraction, claim, cancel))
                .buffer_unordered(extraction.concurrency)
                .collect()
                .await;
            for outcome in outcomes {
                match outcome {
                    JobOutcome::Stored => stats.stored += 1,
                    JobOutcome::Empty => stats.empty += 1,
                    JobOutcome::Failed => stats.failed += 1,
                    JobOutcome::Released => stats.released += 1,
                }
            }
        }
        if stats.claimed > 0 {
            tracing::info!(
                model,
                "memory: extracted from {} session(s): {} stored, {} with nothing to keep, \
                 {} failed, {} given back",
                stats.claimed,
                stats.stored,
                stats.empty,
                stats.failed,
                stats.released
            );
        }
        stats
    }

    /// Extract from one claimed session and settle its job.
    async fn extract_session(
        &self,
        extraction: &Extraction,
        claim: Stage1JobClaim,
        cancel: &CancellationToken,
    ) -> JobOutcome {
        let db = &self.context.db;
        let id = claim.session_id.as_str();
        let token = claim.ownership_token.as_str();
        if cancel.is_cancelled() {
            return self.job_released(&claim).await;
        }
        let turns = match self.session_turns(id).await {
            Ok(turns) => turns,
            Err(e) => {
                let why = format!("couldn't read the session: {}", e.message);
                return self.job_failed(&claim, &why).await;
            }
        };
        let contents = extraction::select_input(&evidence(&turns), extraction.token_limit);
        if contents.is_empty() {
            return self.job_empty(&claim).await;
        }
        // Read now that the request is ready: the session's text goes to
        // no model once it is marked confidential, and a session deleted
        // meanwhile has none to send.
        let session = match db.get_session(id).await {
            Ok(Some(session)) if !session.confidential => session,
            Ok(_) => {
                // Nothing of it is kept, a job included.
                if let Err(e) = db.memories().forget_sessions(&[id]).await {
                    tracing::warn!(session_id = id, "memory: couldn't drop the job: {e:#}");
                }
                return JobOutcome::Released;
            }
            Err(e) => {
                let why = format!("couldn't read the session: {e:#}");
                return self.job_failed(&claim, &why).await;
            }
        };
        let cwd = session.project_root.as_deref().unwrap_or("unknown");
        let messages = [
            ChatMessage::text("system", extraction::SYSTEM_PROMPT),
            ChatMessage::text(
                "user",
                &extraction::input_message(cwd, &koda_core::untrusted::wrap("session", &contents)),
            ),
        ];
        let started = std::time::Instant::now();
        let asked = ask(extraction, &messages, cancel);
        let timeout = self.memories.request_timeout();
        let reply = match tokio::time::timeout(timeout, asked).await {
            Ok(Ok(Some(reply))) => reply,
            // Stopped for a turn: the session is tried again, with no try
            // used up.
            Ok(Ok(None)) => return self.job_released(&claim).await,
            Ok(Err(e)) => return self.job_failed(&claim, &format!("{e:#}")).await,
            Err(_) => {
                let why = format!("no answer within {timeout:?}");
                return self.job_failed(&claim, &why).await;
            }
        };
        let (text, usage) = reply;
        tracing::info!(
            session_id = id,
            model = extraction.settings.model,
            input_bytes = contents.len(),
            prompt_tokens = usage.prompt_tokens,
            completion_tokens = usage.completion_tokens,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "memory: extraction call"
        );
        let output = match StageOneOutput::parse(&text) {
            Ok(output) => output,
            Err(e) => {
                let why = format!("the answer isn't the JSON object asked for: {e}");
                return self.job_failed(&claim, &why).await;
            }
        };
        if output.is_empty() {
            return self.job_empty(&claim).await;
        }
        let slug = Some(output.session_slug.trim()).filter(|slug| !slug.is_empty());
        let stored = db
            .memories()
            .mark_stage1_job_succeeded(
                id,
                token,
                claim.source_updated_at,
                &output.session_summary,
                slug,
            )
            .await;
        match stored {
            Ok(true) => JobOutcome::Stored,
            // The claim was lost: the session was deleted or marked
            // confidential, or another Koda took the job over.
            Ok(false) => JobOutcome::Released,
            Err(e) => {
                tracing::warn!(session_id = id, "memory: couldn't store a summary: {e:#}");
                JobOutcome::Failed
            }
        }
    }

    async fn job_failed(&self, claim: &Stage1JobClaim, why: &str) -> JobOutcome {
        let id = claim.session_id.as_str();
        tracing::warn!(session_id = id, "memory: extraction failed: {why}");
        let failed = self.context.db.memories().mark_stage1_job_failed(
            id,
            &claim.ownership_token,
            why,
            JOB_RETRY_DELAY_SECONDS,
        );
        if let Err(e) = failed.await {
            tracing::warn!(
                session_id = id,
                "memory: couldn't record the failure: {e:#}"
            );
        }
        JobOutcome::Failed
    }

    async fn job_empty(&self, claim: &Stage1JobClaim) -> JobOutcome {
        let id = claim.session_id.as_str();
        let done = self
            .context
            .db
            .memories()
            .mark_stage1_job_succeeded_no_output(id, &claim.ownership_token);
        match done.await {
            Ok(true) => JobOutcome::Empty,
            Ok(false) => JobOutcome::Released,
            Err(e) => {
                tracing::warn!(session_id = id, "memory: couldn't settle the job: {e:#}");
                JobOutcome::Failed
            }
        }
    }

    async fn job_released(&self, claim: &Stage1JobClaim) -> JobOutcome {
        let id = claim.session_id.as_str();
        let released = self
            .context
            .db
            .memories()
            .release_stage1_job(id, &claim.ownership_token);
        if let Err(e) = released.await {
            tracing::warn!(session_id = id, "memory: couldn't give the job back: {e:#}");
        }
        JobOutcome::Released
    }
}

/// The model a pass started with `config` asks: `[memories]
/// extract_model` on the session's provider, an id or an alias, else the
/// session's own model. An alias of another provider is refused.
async fn extraction_model(config: &KodaConfig) -> Result<String, String> {
    let Some(model) = &config.memories.extract_model else {
        return Ok(config.model.clone());
    };
    let (id, _) = crate::settings::resolve_update(config, model)
        .await
        .map_err(|e| format!("extract_model {model:?}: {}", e.message))?;
    Ok(id)
}

/// What a pass started with `config` asks `model` with, on the session's
/// provider and endpoint.
async fn extraction_for(config: &KodaConfig, model: String) -> Extraction {
    let effort = effort_for(config, &model, REASONING_EFFORT);
    let config = on_model(config, model).await;
    let provider = koda_core::providers::create_provider(&config.provider_settings());
    extraction_with(&config, effort, provider)
}

/// `config` with `model` in place of its own, on the same provider and
/// endpoint. Another model than the session's has its own window: it is
/// asked for it, and a window pinned for the session's model
/// (`model_context_window`) isn't taken for it.
pub(super) async fn on_model(config: &KodaConfig, model: String) -> KodaConfig {
    let mut config = config.clone();
    if model != config.model {
        config.model = model.clone();
        config.model_settings.model = model;
        config.context_override = None;
        config.recalculate_model_derived();
        let probe = koda_core::providers::create_provider(&config.provider_settings());
        config.query_and_apply_capabilities(probe.as_ref()).await;
    }
    config
}

/// The reasoning effort a request to `model` carries, for memory work
/// started from a session that runs with `session`: `level` (Codex's low
/// for extraction, its medium for consolidation), where a turn of that
/// session would send an effort at all. On Anthropic the provider sends
/// the level the model takes, or none. Elsewhere an effort is sent as it
/// is set and a server may refuse the parameter, so it is sent only to
/// the session's own model, and only when the session has one chosen.
pub(super) fn effort_for(session: &KodaConfig, model: &str, level: &str) -> Option<String> {
    let takes_one = match session.provider_type {
        koda_core::config::ProviderType::Anthropic => true,
        _ => model == session.model && session.model_settings.reasoning_effort.is_some(),
    };
    takes_one.then(|| level.to_string())
}

/// [`extraction_for`], given the provider and the effort.
fn extraction_with(
    config: &KodaConfig,
    effort: Option<String>,
    provider: Box<dyn LlmProvider + Send + Sync>,
) -> Extraction {
    let mut settings = config.model_settings.clone();
    settings.max_tokens = Some(
        settings
            .max_tokens
            .map_or(MAX_REPLY_TOKENS, |cap| cap.min(MAX_REPLY_TOKENS)),
    );
    settings.reasoning_effort = effort;
    settings.thinking_budget = None;
    settings.task_budget = None;
    settings.deferred_tools = Vec::new();
    settings.no_tool_calls = true;
    settings.output_schema = Some(extraction::output_schema());
    Extraction {
        provider,
        settings,
        token_limit: extraction::input_token_limit(config.max_context_tokens),
        // A local server answers one request at a time.
        concurrency: if runs_locally(config) {
            1
        } else {
            CONCURRENCY_LIMIT
        },
    }
}

/// Send the request and read the whole answer, with what it used. `None`
/// when `cancel` stopped it. However this ends, by an answer, an error,
/// `cancel` or the caller giving up on it (a timeout drops it), the
/// request ends with it: the task reading the reply is stopped as this
/// returns or is dropped, which closes the connection, so a server isn't
/// left writing an answer nobody reads.
async fn ask(
    extraction: &Extraction,
    messages: &[ChatMessage],
    cancel: &CancellationToken,
) -> anyhow::Result<Option<(String, TokenUsage)>> {
    let collector = tokio::select! {
        biased;
        () = cancel.cancelled() => return Ok(None),
        collector = extraction.provider.chat_stream(messages, &[], &extraction.settings) => collector?,
    };
    let mut chunks = collector.rx;
    let _reader = tokio_util::task::AbortOnDropHandle::new(collector.handle);
    let mut text = String::new();
    let mut usage = TokenUsage::default();
    loop {
        let chunk = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(None),
            chunk = chunks.recv() => chunk,
        };
        match chunk {
            Some(StreamChunk::TextDelta(delta)) => text.push_str(&delta),
            Some(StreamChunk::Done(done)) => usage = done,
            Some(StreamChunk::NetworkError(error)) => anyhow::bail!("{error}"),
            Some(_) => {}
            None => break,
        }
    }
    Ok(Some((text, usage)))
}

/// A session's turns as the rows extraction chooses from: each of
/// [`crate::session_text`]'s rows with whose words it is, by the item it
/// is from.
///
/// - What the user typed is the user's. So is an `AskUser` question the
///   user answered, kept with its answer, as Codex keeps an answered
///   `request_user_input`.
/// - The assistant's text is a final answer unless its item says it was a
///   note before more tool calls ([`MessagePhase::Commentary`]).
/// - Anything said under a sub-agent's call is another agent's, and its
///   tool calls are tool rows like any.
fn evidence(turns: &[Turn]) -> Vec<Evidence> {
    let items: HashMap<(&str, &str), &TurnItem> = turns
        .iter()
        .flat_map(|turn| {
            turn.items
                .iter()
                .map(|item| ((turn.id.as_str(), item.item.id()), item))
        })
        .collect();
    let rows = crate::session_text::rows(turns);
    let mut evidence: Vec<Evidence> = Vec::with_capacity(rows.len());
    // The question a row of the user's answers, when the row before it
    // was that `AskUser` call.
    let mut question: Option<(&str, String)> = None;
    for row in &rows {
        let item = items.get(&(row.turn_id, row.item_id)).copied();
        let sub_agent = item.is_some_and(|item| item.parent_item_id.is_some());
        let asked = question
            .take()
            .filter(|(item_id, _)| *item_id == row.item_id && row.kind == RowKind::ToolOutput);
        if let Some((_, question)) = asked {
            let text = format!("Assistant question: {question}\nHuman reply: {}", row.text);
            evidence.push(Evidence {
                kind: EvidenceKind::Human,
                text,
            });
            continue;
        }
        let (kind, text) = match (row.kind, item.map(|item| &item.item)) {
            (RowKind::User | RowKind::Assistant, _) if sub_agent => {
                (EvidenceKind::OtherAgent, row.text.to_string())
            }
            (RowKind::User, _) => (EvidenceKind::Human, row.text.to_string()),
            (
                RowKind::Assistant,
                Some(Item::AgentMessage {
                    phase: Some(MessagePhase::Commentary),
                    ..
                }),
            ) => (EvidenceKind::AssistantCommentary, row.text.to_string()),
            (RowKind::Assistant, _) => (EvidenceKind::AssistantFinal, row.text.to_string()),
            (
                RowKind::ToolCall,
                Some(Item::ToolCall {
                    tool,
                    status: ToolCallStatus::Completed,
                    output: Some(output),
                    ..
                }),
            ) if !sub_agent
                && tool == "AskUser"
                && !output.trim().is_empty()
                && output != koda_core::tools::ask_user::NO_ANSWER =>
            {
                // Given with its answer, the row after it.
                question = Some((row.item_id, row.text.to_string()));
                continue;
            }
            (RowKind::ToolCall, _) => (EvidenceKind::ToolCall, row.text.to_string()),
            (RowKind::ToolOutput, _) => (EvidenceKind::ToolOutput, row.text.to_string()),
        };
        evidence.push(Evidence { kind, text });
    }
    evidence
}

#[cfg(test)]
pub(super) mod tests;
