//! Consolidation, the second phase of the background memory pipeline: an
//! agent that reads what extraction stored, one file per session, and
//! writes the memory summary from it. Codex's memories v2 is the model
//! (`codex-rs/memories/write/src/phase2.rs`, at 065e18b040, Apache-2.0;
//! see NOTICE); Koda follows its steps and its failures' names, except
//! where this says otherwise.
//!
//! `koda_state::memories` holds the one job and chooses the summaries;
//! `koda_core::memory::{consolidation, baseline}` own the folder, its
//! files, its checks and its baseline; this module runs a consolidation
//! and its agent. [`super::memories`] decides when.
//!
//! **A run**, in Codex's order:
//!
//! 1. The folder's lock, without waiting: held elsewhere, another Koda is
//!    consolidating and this one does nothing.
//! 2. The store's job: not claimed while another claim's lease runs,
//!    within six hours of a success, or within an hour of a failure.
//! 3. The summaries are chosen, and each one's session read again from
//!    the sessions' database: a session deleted or marked confidential
//!    since is dropped and its rows removed (Koda's step: the store is a
//!    file of its own).
//! 4. The folder is made ready and its baseline checked; a baseline cut
//!    short by a crash is replaced by an empty one.
//! 5. The chosen summaries become files, and files of sessions no longer
//!    chosen go.
//! 6. The folder is compared with its baseline. Nothing changed, with a
//!    summary that is still valid: done, and the cooldown starts.
//! 7. Otherwise the diff is written for the agent, the agent runs, and
//!    its result is checked: no symbolic link in the folder, and a
//!    summary with the first line, the headings and the size v2 asks for.
//! 8. Only then, and only while the job is still this run's, the summary
//!    is replaced, the folder becomes the new baseline, and the job is
//!    done.
//!
//! A failure at any step leaves the summary and the baseline as they
//! were and the job to be tried again in an hour.
//!
//! **The agent** is a session of its own, run by the engine's one loop
//! like any turn, as Codex runs its agent as a thread: ephemeral, from a
//! source of its own, and deleted when it ends. What it can do is decided
//! by its tools' registry, not by what it is offered
//! ([`koda_core::tools::ToolRegistry::confined`]): `Read`, `Glob` and
//! `Grep` inside the memory folder, `Write` and `Edit` on one file there,
//! and nothing else. No command, no fetch or search, no MCP server, no
//! sub-agent, no skill, no note. Nobody is asked anything: its sink
//! answers for it. It is told Koda's wording of `consolidation_v2.md` and
//! nothing of the user's: no instruction file and no note.
//!
//! **Where Koda differs from Codex, and why:**
//!
//! - The agent writes a draft beside the summary, and Koda puts it in the
//!   summary's place once it has passed the checks; Codex's agent edits
//!   the summary. So a run that fails, is stopped or dies leaves the old
//!   summary whole.
//! - A session deleted or marked confidential while the agent ran stops
//!   the run before it publishes, and the job is given back for the next
//!   pass, which no longer chooses it.
//! - With nothing chosen and nothing in the folder there is nothing to
//!   consolidate: the job is given back and no agent runs, where Codex's
//!   agent would write an empty summary.
//! - A turn that starts on a local model stops the agent: the job is
//!   given back with no cooldown, and nothing is published
//!   ([`super::memories`]).
//! - The model is `[memories] consolidation_model`, else the model of the
//!   session whose turn started the pass; Codex falls back to a model its
//!   provider names.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use koda_core::agent::KodaAgent;
use koda_core::config::{AgentConfinement, KodaConfig};
use koda_core::engine::event::TurnEndReason;
use koda_core::engine::{ApprovalDecision, EngineCommand, EngineEvent, EngineSink};
use koda_core::loop_guard::LoopContinuation;
use koda_core::memory::baseline;
use koda_core::memory::consolidation::{self, SummarySource, WorkspaceLock};
use koda_core::session::KodaSession;
use koda_core::tools::CONFINABLE_TOOLS;
use koda_core::trust::TrustMode;
use koda_state::memories::{ConsolidationClaimOutcome, SelectedOutput};
use koda_state::session_store::{Role, SessionOrigin, SessionStore as _, source};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::Host;
use super::memories::{effort_for, on_model};

/// How long a claim on the job holds: Codex's.
const JOB_LEASE_SECONDS: i64 = 3_600;

/// How long a failed consolidation waits for its next try: Codex's.
const JOB_RETRY_DELAY_SECONDS: i64 = 3_600;

/// How often a running agent's claim is kept alive: Codex's.
const JOB_HEARTBEAT: Duration = Duration::from_secs(90);

/// The reasoning effort consolidation asks for: Codex's.
const REASONING_EFFORT: &str = "medium";

/// The agent's name, in its session's row and its config.
const AGENT_NAME: &str = "memory-consolidation";

/// The most model calls the agent's one turn makes. It reads a diff and
/// some of up to 256 files and writes one: a run that needs more is lost,
/// and stops without a result.
const MAX_AGENT_ITERATIONS: u32 = 100;

/// What came of trying to consolidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Consolidation {
    /// `generate_memories` is off: nothing was looked at.
    Off,
    /// Another consolidation holds the folder.
    Busy,
    /// The job couldn't be claimed, and why: `nothing_stored`,
    /// `cooldown`, `retry_unavailable` or `running`.
    NotDue(&'static str),
    /// Nothing was chosen and the folder holds nothing: the job was given
    /// back.
    NothingToDo,
    /// The folder is as the last consolidation left it: done, with no
    /// agent run.
    Unchanged,
    /// The agent ran and its result was checked and kept.
    Consolidated,
    /// Stopped for a turn, or the host stopping: the job was given back
    /// and nothing was published.
    Stopped,
    /// A session whose summary was chosen was deleted or marked
    /// confidential while the agent ran: the job was given back and
    /// nothing was published.
    Outdated,
    /// It failed, at the step named as Codex names it, and the job waits
    /// an hour.
    Failed(&'static str),
}

/// How a claimed run ended, short of success, which settles the job
/// itself.
enum Unfinished {
    /// Give the job back: no cooldown, no retry delay, no try used.
    GiveBack(Consolidation),
    /// Fail the job with this reason; the detail is for the log.
    Fail(&'static str, String),
}

fn fail(reason: &'static str, detail: impl std::fmt::Display) -> Unfinished {
    Unfinished::Fail(reason, format!("{detail:#}"))
}

/// Run blocking file work off the runtime's threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| anyhow::anyhow!("the task stopped: {e}"))?
}

/// The file a chosen summary becomes.
fn source_of(selected: &SelectedOutput) -> SummarySource {
    SummarySource {
        session_id: selected.output.session_id.clone(),
        created_at: selected.created_at,
        updated_at: selected.output.source_updated_at,
        cwd: selected.cwd.clone(),
        slug: selected.output.session_slug.clone(),
        summary: selected.output.session_summary.clone(),
    }
}

impl Host {
    /// Consolidate now with `config`, whatever model it names, however
    /// recently a consolidation succeeded or failed, and whether or not
    /// the host is quiet: for a caller that wants the memory built from
    /// what is stored, such as an eval after
    /// [`Self::extract_memories_now`]. Everything else holds as in a
    /// scheduled run: nothing runs with `generate_memories` off, a
    /// consolidation running elsewhere is not disturbed, and no session
    /// that was deleted or marked confidential reaches the summary.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "no request reaches it yet: the change that adds memory's controls exposes it"
        )
    )]
    pub(crate) async fn consolidate_memories_now(&self, config: &KodaConfig) -> Consolidation {
        self.consolidate(config, true, &CancellationToken::new())
            .await
    }

    /// One consolidation, if one is due. `on_demand` waives the job's
    /// cooldown and its retry delay. `cancel` stops the agent: the job is
    /// given back and nothing is published.
    pub(super) async fn consolidate(
        &self,
        config: &KodaConfig,
        on_demand: bool,
        cancel: &CancellationToken,
    ) -> Consolidation {
        if !config.memories.generate_memories {
            return Consolidation::Off;
        }
        let store = self.context.db.memories();
        // Nothing was ever extracted: nothing to consolidate, and no
        // folder, lock or store is made to find that out.
        if !store.path().exists() {
            return Consolidation::NotDue("nothing_stored");
        }
        let Some(home) = store.home() else {
            tracing::warn!("memory: the store has no folder above it for the memory folder");
            return Consolidation::Failed("failed_workspace_lock");
        };
        let root = consolidation::memory_root(&home);
        // Before anything is claimed: a model that can't be used is the
        // config's fault, and the job shouldn't lose a try to it.
        let model = match consolidation_model(config).await {
            Ok(model) => model,
            Err(why) => {
                tracing::warn!("memory: no consolidation model, so no consolidation: {why}");
                return Consolidation::Failed("failed_model");
            }
        };

        let lock_root = root.clone();
        let lock = blocking(move || Ok(WorkspaceLock::try_acquire(&lock_root))).await;
        let _lock = match lock {
            Ok(Ok(lock)) => lock,
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {
                return Consolidation::Busy;
            }
            Ok(Err(e)) => {
                tracing::warn!("memory: couldn't lock the memory folder: {e}");
                return Consolidation::Failed("failed_workspace_lock");
            }
            Err(e) => {
                tracing::warn!("memory: couldn't lock the memory folder: {e:#}");
                return Consolidation::Failed("failed_workspace_lock");
            }
        };

        let claim = store
            .try_claim_consolidation(AGENT_NAME, JOB_LEASE_SECONDS, on_demand)
            .await;
        let (token, watermark) = match claim {
            Ok(ConsolidationClaimOutcome::Claimed {
                ownership_token,
                input_watermark,
            }) => (ownership_token, input_watermark),
            Ok(ConsolidationClaimOutcome::SkippedNothingStored) => {
                return Consolidation::NotDue("nothing_stored");
            }
            Ok(ConsolidationClaimOutcome::SkippedCooldown) => {
                return Consolidation::NotDue("cooldown");
            }
            Ok(ConsolidationClaimOutcome::SkippedRetryUnavailable) => {
                return Consolidation::NotDue("retry_unavailable");
            }
            Ok(ConsolidationClaimOutcome::SkippedRunning) => {
                return Consolidation::NotDue("running");
            }
            Err(e) => {
                tracing::warn!("memory: couldn't claim the consolidation job: {e:#}");
                return Consolidation::Failed("failed_claim");
            }
        };

        let run = self.consolidate_claimed(config, &model, &root, &token, watermark, cancel);
        let outcome = match run.await {
            Ok(outcome) => outcome,
            Err(unfinished) => {
                // Whatever the run left beside the memory goes: a diff or
                // a draft is not memory, and the next run makes its own.
                let folder = root.clone();
                let cleared = blocking(move || {
                    if folder.is_dir() {
                        consolidation::remove_run_files(&folder)?;
                    }
                    Ok(())
                });
                if let Err(e) = cleared.await {
                    tracing::warn!("memory: couldn't clear the run's files: {e:#}");
                }
                match unfinished {
                    Unfinished::GiveBack(outcome) => {
                        if let Err(e) = store.release_consolidation(&token).await {
                            tracing::warn!("memory: couldn't give the job back: {e:#}");
                        }
                        outcome
                    }
                    Unfinished::Fail(reason, detail) => {
                        tracing::warn!("memory: consolidation failed ({reason}): {detail}");
                        let failed = store
                            .mark_consolidation_failed(&token, reason, JOB_RETRY_DELAY_SECONDS)
                            .await;
                        if let Err(e) = failed {
                            tracing::warn!("memory: couldn't record the failure: {e:#}");
                        }
                        Consolidation::Failed(reason)
                    }
                }
            }
        };
        tracing::info!(model, "memory: consolidation: {outcome:?}");
        outcome
    }

    /// A claimed run, from choosing the summaries to settling the job on
    /// success. An `Err` is the caller's to settle.
    async fn consolidate_claimed(
        &self,
        config: &KodaConfig,
        model: &str,
        root: &Path,
        token: &str,
        claimed_watermark: i64,
        cancel: &CancellationToken,
    ) -> Result<Consolidation, Unfinished> {
        let store = self.context.db.memories();
        let memories = &config.memories;
        let selected = store
            .consolidation_selection(
                memories.max_raw_memories_for_consolidation,
                memories.max_unused_days,
            )
            .await
            .map_err(|e| fail("failed_load_stage1_outputs", e))?;
        // Nothing chosen and no folder: nothing was ever consolidated,
        // and nothing is made to say so.
        if selected.is_empty() && !root.exists() {
            return Err(Unfinished::GiveBack(Consolidation::NothingToDo));
        }
        let watermark = selected
            .iter()
            .map(|selected| selected.output.source_updated_at)
            .max()
            .unwrap_or(claimed_watermark)
            .max(claimed_watermark);
        let snapshot: Vec<(String, i64)> = selected
            .iter()
            .map(|selected| {
                (
                    selected.output.session_id.clone(),
                    selected.output.source_updated_at,
                )
            })
            .collect();

        let folder = root.to_path_buf();
        blocking(move || {
            consolidation::prepare(&folder)?;
            baseline::ensure(&folder)
        })
        .await
        .map_err(|e| fail("failed_prepare_workspace", e))?;

        let folder = root.to_path_buf();
        let sources: Vec<SummarySource> = selected.iter().map(source_of).collect();
        blocking(move || consolidation::sync_summaries(&folder, &sources).map(|_| ()))
            .await
            .map_err(|e| fail("failed_sync_workspace_inputs", e))?;

        let folder = root.to_path_buf();
        let (diff, summary_valid, has_summary) = blocking(move || {
            let diff = baseline::diff(&folder)?;
            let summary = consolidation::validate_summary(&folder, consolidation::SUMMARY_FILE);
            let has_summary = folder.join(consolidation::SUMMARY_FILE).exists();
            Ok((diff, summary.is_ok(), has_summary))
        })
        .await
        .map_err(|e| fail("failed_workspace_status", e))?;
        if !diff.has_changes() && summary_valid {
            return self
                .succeeded(token, watermark, &snapshot, Consolidation::Unchanged)
                .await;
        }
        if !diff.has_changes() && selected.is_empty() && !has_summary {
            return Err(Unfinished::GiveBack(Consolidation::NothingToDo));
        }

        let folder = root.to_path_buf();
        blocking(move || consolidation::write_diff_file(&folder, &diff))
            .await
            .map_err(|e| fail("failed_workspace_diff_file", e))?;

        if cancel.is_cancelled() {
            return Err(Unfinished::GiveBack(Consolidation::Stopped));
        }
        let agent_config = agent_config(config, model.to_string()).await;
        match self.run_agent(&agent_config, root, token, cancel).await {
            AgentEnd::Completed => {}
            AgentEnd::Stopped => return Err(Unfinished::GiveBack(Consolidation::Stopped)),
            AgentEnd::Failed(why) => {
                // As Codex does after an agent that didn't finish.
                let folder = root.to_path_buf();
                let _ = blocking(move || Ok(consolidation::remove_symlinks(&folder)?)).await;
                return Err(fail("failed_agent", why));
            }
        }

        // The result is checked before anything is replaced.
        let folder = root.to_path_buf();
        blocking(move || {
            let links = consolidation::remove_symlinks(&folder)?;
            anyhow::ensure!(
                links == 0,
                "removed {links} symbolic link(s) from the memory folder"
            );
            // No draft: the agent found nothing to change, and then the
            // summary it left alone must be one.
            let result = if consolidation::has_draft(&folder) {
                consolidation::DRAFT_FILE
            } else {
                consolidation::SUMMARY_FILE
            };
            consolidation::validate_summary(&folder, result).map(|_| ())
        })
        .await
        .map_err(|e| fail("failed_invalid_artifacts", e))?;

        // Deleted or marked confidential while the agent read its
        // summary: nothing made from it is published.
        for (session_id, _) in &snapshot {
            let keeps = store
                .session_keeps_memory(session_id)
                .await
                .map_err(|e| fail("failed_load_stage1_outputs", e))?;
            if !keeps {
                if let Err(e) = store.forget_sessions(&[session_id.as_str()]).await {
                    tracing::warn!("memory: couldn't remove a session's rows: {e:#}");
                }
                return Err(Unfinished::GiveBack(Consolidation::Outdated));
            }
        }

        // Not replaced, and not made the baseline, by a run that no
        // longer holds the job.
        match store
            .heartbeat_consolidation(token, JOB_LEASE_SECONDS)
            .await
        {
            Ok(true) => {}
            Ok(false) => return Err(fail("failed_confirm_ownership", "the job was taken over")),
            Err(e) => return Err(fail("failed_confirm_ownership", e)),
        }

        let folder = root.to_path_buf();
        blocking(move || {
            if consolidation::has_draft(&folder) {
                consolidation::publish_draft(&folder)?;
            }
            consolidation::remove_run_files(&folder)?;
            baseline::reset(&folder)
        })
        .await
        .map_err(|e| fail("failed_workspace_commit", e))?;
        self.succeeded(token, watermark, &snapshot, Consolidation::Consolidated)
            .await
    }

    /// Mark the job done, which starts its cooldown, with the rows this
    /// run took.
    async fn succeeded(
        &self,
        token: &str,
        watermark: i64,
        snapshot: &[(String, i64)],
        outcome: Consolidation,
    ) -> Result<Consolidation, Unfinished> {
        let store = self.context.db.memories();
        match store
            .mark_consolidation_succeeded(token, watermark, snapshot)
            .await
        {
            Ok(true) => Ok(outcome),
            Ok(false) => Err(fail("failed_confirm_ownership", "the job was taken over")),
            Err(e) => Err(fail("failed_confirm_ownership", e)),
        }
    }

    /// Run the agent in the memory folder `root` until its turn ends,
    /// keeping the job's claim alive meanwhile. Its session is made for
    /// the run and deleted after it.
    async fn run_agent(
        &self,
        config: &KodaConfig,
        root: &Path,
        token: &str,
        cancel: &CancellationToken,
    ) -> AgentEnd {
        let db = &self.context.db;
        let store = db.memories();
        // What a Koda that stopped mid-run left: its agent's session,
        // with the summaries it had read.
        match store.consolidation_agent_sessions().await {
            Ok(left) => {
                for id in left {
                    if let Err(e) = db.delete_session(&id).await {
                        tracing::warn!("memory: couldn't delete an agent's session: {e:#}");
                    }
                }
            }
            Err(e) => tracing::warn!("memory: couldn't list agents' sessions: {e:#}"),
        }
        let origin = SessionOrigin {
            source: Some(source::MEMORY_CONSOLIDATION.to_string()),
            ephemeral: true,
            ..Default::default()
        };
        let session_id = match db.create_session_from(AGENT_NAME, root, &origin).await {
            Ok(id) => id,
            Err(e) => return AgentEnd::Failed(format!("couldn't make its session: {e:#}")),
        };
        let end = self
            .run_agent_in(&session_id, config, root, token, cancel)
            .await;
        if let Err(e) = db.delete_session(&session_id).await {
            tracing::warn!("memory: couldn't delete the agent's session: {e:#}");
        }
        end
    }

    /// [`Self::run_agent`], in the session made for it.
    async fn run_agent_in(
        &self,
        session_id: &str,
        config: &KodaConfig,
        root: &Path,
        token: &str,
        cancel: &CancellationToken,
    ) -> AgentEnd {
        let db = &self.context.db;
        let store = db.memories();
        let prompt = consolidation::prompt(root);
        if let Err(e) = db
            .insert_message(session_id, &Role::User, Some(&prompt), None, None, None)
            .await
        {
            return AgentEnd::Failed(format!("couldn't store its task: {e:#}"));
        }
        let agent = match KodaAgent::new(config, root.to_path_buf(), false).await {
            Ok(agent) => Arc::new(agent),
            Err(e) => return AgentEnd::Failed(format!("couldn't build the agent: {e:#}")),
        };
        let mut session = KodaSession::new(
            session_id.to_string(),
            agent,
            db.clone(),
            config,
            TrustMode::Auto,
        )
        .await;
        let (commands, mut inbox) = mpsc::channel(32);
        let sink = AgentSink::new(commands);
        // Stopped by the caller, or by this run when it loses the job.
        let stop = cancel.child_token();
        let turn_id = uuid::Uuid::new_v4().to_string();
        let turn =
            session.run_turn_as(turn_id, config, None, &sink, &mut inbox, Some(stop.clone()));
        tokio::pin!(turn);
        let mut beat = tokio::time::interval(JOB_HEARTBEAT);
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // The first tick is at once: the claim was just made.
        beat.tick().await;
        let mut lost: Option<String> = None;
        let ran = loop {
            tokio::select! {
                ran = &mut turn => break ran,
                _ = beat.tick(), if lost.is_none() => {
                    match store.heartbeat_consolidation(token, JOB_LEASE_SECONDS).await {
                        Ok(true) => {}
                        Ok(false) => {
                            lost = Some("the job was taken over while the agent ran".to_string());
                            stop.cancel();
                        }
                        Err(e) => {
                            lost = Some(format!("couldn't keep the job's claim alive: {e:#}"));
                            stop.cancel();
                        }
                    }
                }
            }
        };
        let (reason, usage) = sink.ended();
        if let Some(usage) = usage {
            tracing::info!(
                model = config.model,
                "memory: the consolidation agent made {} model call(s): {} tokens in, {} out",
                usage.api_calls,
                usage.prompt_tokens,
                usage.completion_tokens
            );
        }
        if let Some(why) = lost {
            return AgentEnd::Failed(why);
        }
        if cancel.is_cancelled() {
            return AgentEnd::Stopped;
        }
        if let Err(e) = ran {
            return AgentEnd::Failed(format!("{e:#}"));
        }
        match reason {
            Some(TurnEndReason::Complete) => AgentEnd::Completed,
            Some(TurnEndReason::Cancelled) => AgentEnd::Stopped,
            Some(TurnEndReason::Error { message } | TurnEndReason::BudgetSpent { message }) => {
                AgentEnd::Failed(message)
            }
            Some(other) => AgentEnd::Failed(format!("its turn ended {other:?}")),
            None => AgentEnd::Failed("its turn ended without saying how".to_string()),
        }
    }
}

/// How the agent's turn ended.
enum AgentEnd {
    /// With a final answer: its result is there to check.
    Completed,
    /// Stopped by the caller.
    Stopped,
    /// With an error, or without the job.
    Failed(String),
}

/// What the agent's turn tells its client, which is nobody: the turn's
/// end is kept, and every question is answered here, at once.
///
/// The registry has already refused everything the agent may not do, so
/// the one question left is the approval a write under Koda's own folder
/// asks, which is where the memory folder is: a `Write` or an `Edit`
/// that got this far is to the draft, and is approved. Anything else is
/// refused, a question gets no answer, and a turn at its limit of model
/// calls stops.
struct AgentSink {
    commands: mpsc::Sender<EngineCommand>,
    ended: Mutex<(
        Option<TurnEndReason>,
        Option<koda_core::engine::event::UsageTotals>,
    )>,
}

impl AgentSink {
    fn new(commands: mpsc::Sender<EngineCommand>) -> Self {
        Self {
            commands,
            ended: Mutex::default(),
        }
    }

    /// How the turn ended, and what it used.
    fn ended(
        &self,
    ) -> (
        Option<TurnEndReason>,
        Option<koda_core::engine::event::UsageTotals>,
    ) {
        let ended = self.ended.lock().unwrap_or_else(PoisonError::into_inner);
        ended.clone()
    }

    fn answer(&self, command: EngineCommand) {
        if let Err(e) = self.commands.try_send(command) {
            tracing::warn!("memory: the consolidation agent's answer wasn't taken: {e}");
        }
    }
}

impl EngineSink for AgentSink {
    fn emit(&self, event: EngineEvent) {
        match event {
            EngineEvent::ApprovalRequest { id, tool_name, .. } => {
                let decision = match tool_name.as_str() {
                    "Write" | "Edit" => ApprovalDecision::Approve,
                    _ => ApprovalDecision::Reject,
                };
                self.answer(EngineCommand::ApprovalResponse { id, decision });
            }
            EngineEvent::AskUserRequest { id, .. } => {
                self.answer(EngineCommand::AskUserResponse {
                    id,
                    answer: String::new(),
                });
            }
            EngineEvent::LoopCapReached { id, .. } => {
                self.answer(EngineCommand::LoopDecision {
                    id,
                    action: LoopContinuation::Stop,
                });
            }
            EngineEvent::TurnSummary { usage, .. } => {
                self.ended.lock().unwrap_or_else(PoisonError::into_inner).1 = Some(usage);
            }
            EngineEvent::TurnEnd { reason, .. } => {
                self.ended.lock().unwrap_or_else(PoisonError::into_inner).0 = Some(reason);
            }
            _ => {}
        }
    }

    /// Nobody is there: a tool shouldn't point the model at a way out it
    /// can't take.
    fn can_ask(&self) -> bool {
        false
    }
}

/// The model a consolidation started with `config` runs on:
/// `[memories] consolidation_model` on the session's provider, else the
/// session's own.
async fn consolidation_model(config: &KodaConfig) -> Result<String, String> {
    let Some(model) = &config.memories.consolidation_model else {
        return Ok(config.model.clone());
    };
    let (id, _) = crate::settings::resolve_update(config, model)
        .await
        .map_err(|e| format!("consolidation_model {model:?}: {}", e.message))?;
    Ok(id)
}

/// What the agent runs with, for a consolidation started from a session
/// that runs with `config`: that session's provider and endpoint, `model`,
/// and nothing else of the session's. Its tools are the file tools, held
/// to the memory folder with the baseline hidden and the draft the one
/// file it writes; it has no goals, no instructions of the user's and no
/// notes, and its turn makes no memory of its own.
async fn agent_config(config: &KodaConfig, model: String) -> KodaConfig {
    let effort = effort_for(config, &model, REASONING_EFFORT);
    let mut config = on_model(config, model).await;
    config.agent_name = AGENT_NAME.to_string();
    config.system_prompt = consolidation::AGENT_PROMPT.to_string();
    config.allowed_tools = CONFINABLE_TOOLS
        .iter()
        .map(|tool| tool.to_string())
        .collect();
    config.disallowed_tools = Vec::new();
    config.confine = Some(AgentConfinement {
        hidden: vec![".git".to_string()],
        writable: vec![consolidation::DRAFT_FILE.to_string()],
    });
    config.max_iterations = MAX_AGENT_ITERATIONS;
    config.model_settings.reasoning_effort = effort;
    config.trust = TrustMode::Auto;
    config.goals = false;
    config.shell_search = false;
    config.file_mentions = false;
    config.skip_memory = true;
    config.developer_instructions = None;
    config.turn_token_budget = None;
    config.memories.generate_memories = false;
    config
}

/// Where the memory folder of the store `db`'s Koda is, for a test.
#[cfg(test)]
pub(super) fn root_of(db: &koda_state::db::Database) -> std::path::PathBuf {
    consolidation::memory_root(&db.memories().home().expect("the store has a home"))
}

#[cfg(test)]
mod tests;
