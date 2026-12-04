//! One session on the host: the task that owns it and runs its turns.
//!
//! The task owns the [`KodaSession`], its engine command channel and the
//! running turn. While a turn runs it keeps reading the client's commands:
//! an interrupt cancels the turn and is answered once it has stopped, a
//! steer goes to the engine as [`EngineCommand::QueueNext`], and an answer
//! to a server request goes back as the engine command it stands for.
//! Codex's turn requests are the model
//! (`app-server/src/request_processors/turn_processor.rs`).
//!
//! [`HostSink`] turns the session's engine events into protocol messages
//! and puts them on the client's queue, holding its lock while it does, so
//! events from a turn and its sub-agents keep the order they happened in.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::AtomicI64;
use std::sync::{Arc, Mutex, PoisonError};

use koda_core::agent::KodaAgent;
use koda_core::config::KodaConfig;
use koda_core::engine::{ApprovalDecision, EngineCommand, EngineEvent, EngineSink};
use koda_core::loop_guard::LoopContinuation;
use koda_core::providers::ImageData;
use koda_core::session::KodaSession;
use koda_protocol::item::{self, ToolCallApprovalResponse, UserInputResponse};
use koda_protocol::rpc::{ErrorObject, RequestId, codes};
use koda_protocol::server::WarningNotification;
use koda_protocol::session::{
    ApprovalPolicy, Session, SessionCompactStartResponse, SessionSettingsUpdateParams,
    SessionSettingsUpdateResponse, SessionSettingsUpdatedNotification, SessionStartedNotification,
};
use koda_protocol::turn::{
    LoopCapDecision, LoopCapResponse, Turn, TurnError, TurnInterruptParams, TurnInterruptResponse,
    TurnStartParams, TurnStartResponse, TurnStatus, TurnSteerParams, TurnSteerResponse, UserInput,
};
use koda_protocol::{ServerNotification, ServerRequest};
use koda_state::db::{Database, Role};
use koda_state::session_store::SessionStore;
use tokio::sync::{mpsc, oneshot};

use crate::events::{EventProjector, Outgoing};
use crate::host::{Answer, to_json};
use koda_core::mcp::manager::SharedMcpManager;

/// Open server requests, by id: the session each belongs to. Shared by the
/// host, which routes a client's answer, and every session's sink.
pub(crate) type OpenRequests = Arc<Mutex<HashMap<RequestId, String>>>;

/// What each open session is doing, by id. Shared by the host, which says
/// it of a listed session, and every session's sink, which keeps its own.
pub(crate) type Statuses = Arc<Mutex<HashMap<String, koda_protocol::session::SessionStatus>>>;

/// What a session's task is asked to do.
pub(crate) enum SessionCommand {
    /// `turn/start`.
    StartTurn {
        params: TurnStartParams,
        reply: oneshot::Sender<Answer>,
    },
    /// `review/start`.
    StartReview {
        params: koda_protocol::review::ReviewStartParams,
        reply: oneshot::Sender<Answer>,
    },
    /// `turn/interrupt`.
    Interrupt {
        params: TurnInterruptParams,
        reply: oneshot::Sender<Answer>,
    },
    /// `turn/steer`.
    Steer {
        params: TurnSteerParams,
        reply: oneshot::Sender<Answer>,
    },
    /// `session/compact/start`.
    Compact { reply: oneshot::Sender<Answer> },
    /// `session/context/read`: measured now while idle; during a turn, as
    /// its latest model call measured it.
    ReadContext { reply: oneshot::Sender<Answer> },
    /// `session/revert`.
    Rewind {
        before_turn_id: String,
        reply: oneshot::Sender<Answer>,
    },
    /// `session/settings/update`.
    UpdateSettings {
        params: SessionSettingsUpdateParams,
        reply: oneshot::Sender<Answer>,
    },
    /// The client's answer to one of this session's server requests.
    Respond { id: RequestId, result: Answer },
    /// `config/mcpServer/reload`: take the stored MCP servers again, now
    /// when idle or once the running turn has ended. `done` is dropped once
    /// the session has taken them, or, during a turn, queued them.
    ReloadMcp { done: oneshot::Sender<()> },
    /// `session/goal/set`, `session/goal/get` or `session/goal/clear`.
    Goal {
        request: GoalRequest,
        reply: oneshot::Sender<Answer>,
    },
    /// Stop the turn, if one runs, and end the task. `done`, if given, is
    /// dropped once the task has ended.
    Shutdown { done: Option<oneshot::Sender<()>> },
    /// Store the session's turns sent so far, then answer on `done` with its
    /// latest turn as it stands, so a read of the store that follows sees
    /// all of them, and the items still open can be laid over them.
    FlushHistory {
        done: oneshot::Sender<Option<crate::live_turn::LiveTurn>>,
    },
    /// Fail as a bug in the session would, for testing how that ends.
    #[cfg(test)]
    Panic,
    /// A client asked to join the open session: put the session as it
    /// stands on its message queue, marked with `token`
    /// ([`Outgoing::Joined`]), and say on `reply` whether that worked.
    Join {
        token: u64,
        reply: oneshot::Sender<Result<(), ErrorObject>>,
    },
    /// `session/name/set`: store the name, after anything queued before
    /// it, so a first prompt sent earlier can't title the session over it;
    /// a later one no longer does.
    Named {
        name: String,
        done: oneshot::Sender<Result<(), String>>,
    },
}

impl SessionCommand {
    /// Answer the command's request with `error`, if it has one.
    pub(crate) fn refuse(self, error: ErrorObject) {
        match self {
            Self::StartTurn { reply, .. }
            | Self::StartReview { reply, .. }
            | Self::Interrupt { reply, .. }
            | Self::Steer { reply, .. }
            | Self::Compact { reply }
            | Self::ReadContext { reply }
            | Self::Rewind { reply, .. }
            | Self::Goal { reply, .. }
            | Self::UpdateSettings { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Join { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Respond { .. }
            | Self::ReloadMcp { .. }
            | Self::Shutdown { .. }
            | Self::FlushHistory { .. }
            | Self::Named { .. } => {}
            #[cfg(test)]
            Self::Panic => {}
        }
    }
}

/// The answer to `session/context/read`, from the context as measured.
fn context_answer(context: Option<koda_protocol::context::ContextBreakdown>) -> Answer {
    match context {
        Some(context) => to_json(koda_protocol::context::SessionContextReadResponse { context }),
        None => Err(invalid(
            "the context isn't measured yet: the turn's first request is still being built",
        )),
    }
}

/// A request about the session's goal.
pub(crate) enum GoalRequest {
    Set(koda_protocol::goal::SessionGoalSetParams),
    Get,
    Clear,
}

/// What the host hears of every session's turns, so it can extract memory
/// from past sessions beside a turn or while the model is idle, and get
/// out of the way of the next turn. No call waits.
pub(crate) trait TurnWatch: Send + Sync {
    /// A user's message is starting a new turn in session `session_id`,
    /// which a person attends and Koda keeps, and whose config has
    /// memories generated: where Codex starts its memory pass. Followed
    /// by [`Self::turn_starting`]. Not said of a steer, of a turn Koda
    /// starts by itself, or of a `koda exec` run's, an ephemeral
    /// session's or a sub-agent's.
    fn user_turn(&self, session_id: &str, config: &KodaConfig);
    /// A turn is starting.
    fn turn_starting(&self);
    /// A turn has ended, however it ended.
    fn turn_ended(&self);
}

/// Whether a user's turn in a session opened from `origin`, stored as
/// `stored`, starts a memory pass: only in a session a person attends
/// (the terminal UI's, or another client's of the server), and never in
/// an ephemeral session or a sub-agent's, where Codex starts none either.
/// Codex lets `codex exec` start one; Koda doesn't, so a scripted or an
/// eval run spends no model call on it.
pub(crate) fn starts_memory_pass(
    origin: &koda_state::session_store::SessionOrigin,
    stored: &koda_state::session_store::SessionInfo,
) -> bool {
    use koda_state::session_store::source;
    matches!(
        origin.source.as_deref(),
        Some(source::CLI | source::APP_SERVER)
    ) && !origin.ephemeral
        && !stored.ephemeral
        && stored.parent_session_id.is_none()
}

/// What every session on a host shares.
#[derive(Clone)]
pub(crate) struct SessionContext {
    pub config: KodaConfig,
    /// `~/.config/koda/config.toml`, read again for each new session.
    pub config_file: koda_config::ConfigFile,
    pub project_root: PathBuf,
    pub db: Database,
    /// This machine's sandbox, checked once as the host starts.
    pub sandbox: koda_protocol::state::SandboxState,
    pub events: mpsc::UnboundedSender<Outgoing>,
    pub request_ids: Arc<AtomicI64>,
    pub open_requests: OpenRequests,
    pub statuses: Statuses,
    /// Set once the first session has checked this run's effort and
    /// thinking budget against its model ([`crate::settings::check_run_reasoning`]).
    pub run_checked: Arc<std::sync::atomic::AtomicBool>,
    /// Told when a session's turn starts and ends.
    pub turns: Arc<dyn TurnWatch>,
}

/// A session, open and ready for a turn.
pub(crate) struct OpenSession {
    pub session: Session,
    pub commands: mpsc::UnboundedSender<SessionCommand>,
    pub handles: SessionHandles,
    pub task: SessionTask,
    /// A resumed session's stored token counts, which the host sends the
    /// client that resumed it, as Codex replays a thread's on attach.
    pub restored_usage: Option<koda_protocol::session::TokenUsage>,
}

/// Open a session: `resume` names an earlier one, or `None` starts one.
pub(crate) async fn open(
    context: SessionContext,
    resume: Option<String>,
    policy: ApprovalPolicy,
    mut choice: crate::settings::ModelChoice,
    origin: koda_state::session_store::SessionOrigin,
) -> Result<OpenSession, ErrorObject> {
    let SessionContext {
        mut config,
        config_file: context_file,
        project_root,
        db,
        sandbox: _,
        events,
        request_ids,
        open_requests,
        statuses,
        run_checked,
        turns,
    } = context;

    let resumed = resume.is_some();
    let loaded = crate::config_file::load(&context_file)?;
    // A new session starts in the file's mode (with `--mode` over it), else
    // the host's.
    if let Some(file_mode) = crate::config_file::mode(&loaded) {
        config.trust = file_mode;
    }
    // A resumed session keeps its own provider, endpoint, model choice and
    // mode unless the client names others, as Codex's `thread/resume` does.
    let mut mode = config.trust;
    // The session's writer lock, held while it is open (taken below for a
    // new one).
    let mut writer = None;
    if let Some(id) = &resume {
        // By its full id, as Codex's `thread/resume` takes one: a client
        // matches a shorter one over `session/list`.
        let stored = db
            .get_session(id)
            .await
            .map_err(|e| internal(format!("couldn't read the session: {e:#}")))?
            .ok_or_else(|| {
                ErrorObject::new(
                    codes::INVALID_PARAMS,
                    format!("no session '{id}'. Run `koda` and type /sessions to list them."),
                )
            })?;
        // Before anything is written: one process writes a session at a
        // time, as Codex's `thread/resume` takes the thread's writer lock.
        writer = Some(take_writer(&db, id).await?);
        // A provider the client doesn't name is the session's own, with its
        // endpoint, whether or not it names a model; `koda exec resume
        // --model` once fell back to the host's provider.
        if choice.provider.is_none() {
            choice.provider = stored.provider;
            choice.base_url = choice.base_url.or(stored.base_url);
            choice.model = choice.model.or(stored.model);
        }
        if let Some(saved) = stored
            .mode
            .as_deref()
            .and_then(koda_core::trust::TrustMode::parse)
        {
            mode = saved;
        }
    }
    // A new session takes the saved choice where the client named nothing,
    // as a Codex thread starts from `config.toml`'s defaults.
    let saved = crate::config_file::values(&loaded);
    if !resumed {
        choice = crate::settings::with_saved(choice, &saved);
    }
    let alias = crate::settings::apply_start(&mut config, &choice, &saved.model_providers).await?;
    crate::settings::detect_model(&mut config).await;
    // The file's effort, window, retries and timeouts, now that the
    // provider is known, before the provider is asked for its window.
    crate::config_file::apply_settings(&mut config, &loaded);
    // The run's effort and thinking budget were asked for the model the run
    // starts with, so its first session refuses one that model doesn't take,
    // as Codex refuses an effort asked for a model. A later session on
    // another model (`/provider`, `/new`) has them corrected at request
    // time, as Codex falls back when a switch lands on a model without it.
    if !run_checked.swap(true, std::sync::atomic::Ordering::Relaxed) {
        crate::settings::check_run_reasoning(&config, &loaded)?;
    }

    // Ask the provider for the model's window first. A guess is said once
    // the session has started.
    let probe = koda_core::providers::create_provider(&config.provider_settings());
    let source = config.query_and_apply_capabilities(probe.as_ref()).await;
    let notice = config.assumed_context_notice(source);

    let id = match resume {
        Some(id) => id,
        None => db
            .create_session_from(&config.agent_name, &project_root, &origin)
            .await
            .map_err(|e| internal(format!("couldn't create the session: {e:#}")))?,
    };
    let writer = match writer {
        Some(writer) => writer,
        None => match take_writer(&db, &id).await {
            Ok(writer) => writer,
            Err(e) => {
                let _ = db.delete_session(&id).await;
                return Err(e);
            }
        },
    };
    db.set_session_model(
        &id,
        &config.provider_type.to_string(),
        &config.base_url,
        alias.unwrap_or(&config.model),
    )
    .await
    .map_err(|e| internal(format!("couldn't record the session's model: {e:#}")))?;

    // Every session's agent is the host's, as Codex's server builds each
    // thread's: a front end never hands it one. The prompt's quick reference
    // is for a session a person answers.
    let interactive = policy != ApprovalPolicy::Never;
    let mut agent = KodaAgent::new(&config, project_root, interactive)
        .await
        .map_err(|e| internal(format!("couldn't build the agent: {e:#}")))?;
    crate::builtin_skills::inject_builtin_skills(&mut agent);
    agent.rebuild_system_prompt(&config);
    // Nobody attends the session: its background commands get a time
    // limit, as Claude Code's do in `claude -p`, so a client that waits for
    // them (`koda exec`) isn't held forever by a server left running.
    if !interactive {
        agent
            .tools
            .bg_registry
            .set_time_limit(config.background_time_limit);
    }
    let agent = Arc::new(agent);
    let history = crate::history::HistoryWriter::spawn(db.clone(), id.clone());
    let mut session = KodaSession::new(id.clone(), agent, db, &config, mode).await;
    // A resumed session already has its title.
    session.title_set = resumed;

    // Its MCP servers start in the background; opening waits only for the
    // required ones, and fails when one of them does, as Codex's does.
    let mcp = session.mcp();
    let servers = crate::mcp::configured(&context_file)?;
    let on_status = crate::mcp::status_fn(&id, &events);
    if let Err(e) = session.start_mcp(servers, Some(on_status)).await {
        if let Some(mcp) = &mcp {
            mcp.write().await.shutdown().await;
        }
        if !resumed {
            let _ = session.db.delete_session(&id).await;
        }
        return Err(internal(format!("{e:#}")));
    }

    let stored = session
        .db
        .get_session(&id)
        .await
        .map_err(|e| internal(format!("couldn't read the session: {e:#}")))?
        .ok_or_else(|| internal(format!("session {id} isn't stored")))?;
    // Open, and doing nothing yet.
    statuses
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(id.clone(), koda_protocol::session::SessionStatus::Idle);
    let settings = crate::settings::report(&config, alias, mode);
    let mcp_tools = match session.agent.tools.mcp_manager() {
        Some(mgr) => koda_core::tools::catalog::mcp_definitions_from(
            &*mgr.read().await,
            &config.allowed_tools,
            &config.disallowed_tools,
        ),
        None => Vec::new(),
    };
    let described = Session {
        status: Some(koda_protocol::session::SessionStatus::Idle),
        settings: Some(Box::new(settings.clone())),
        model: Some(config.model.clone()),
        model_provider: Some(config.provider_type.meta().name.to_string()),
        context_window: Some(config.max_context_tokens as u64),
        mode: Some(mode),
        tools: Some(
            session
                .agent
                .turn_tool_defs(&config, mcp_tools)
                .iter()
                .map(|tool| tool.name.clone())
                .collect(),
        ),
        git_info: koda_git::info(&session.agent.project_root)
            .await
            .map(|info| koda_protocol::session::GitInfo {
                sha: info.sha,
                branch: info.branch,
                origin_url: info.origin_url,
            }),
        instruction_sources: Some(
            koda_core::memory::instruction_sources(&session.agent.project_root)
                .iter()
                .map(|path| path.display().to_string())
                .collect(),
        ),
        ..describe(&stored)
    };
    let _ = events.send(Outgoing::Notification(ServerNotification::SessionStarted(
        SessionStartedNotification {
            session: described.clone(),
            koda_version: env!("CARGO_PKG_VERSION").to_string(),
        },
    )));
    // A Claude model pinned while its line has moved on.
    let pinned_older = (config.provider_type == koda_core::config::ProviderType::Anthropic)
        .then(|| koda_core::model_alias::pinned_older_notice(&config.model))
        .flatten();
    for message in notice.into_iter().chain(pinned_older) {
        let _ = events.send(Outgoing::Notification(ServerNotification::Warning(
            WarningNotification {
                session_id: Some(id.clone()),
                message,
            },
        )));
    }

    // A resumed session's counts go on from what its stored calls used,
    // as Codex restores a thread's. Input tokens count cached ones, by the
    // provider's rule, as live calls do.
    let mut projector =
        EventProjector::with_request_ids(&id, request_ids).with_agent(Arc::clone(&session.agent));
    let restored_usage = if resumed {
        let stored = session
            .db
            .session_usage_by_agent(&id)
            .await
            .map_err(|e| internal(format!("couldn't read the session's usage: {e:#}")))?;
        // Its own latest call: how full its context was when it stopped.
        let last = session
            .db
            .last_call_usage(&id)
            .await
            .map_err(|e| internal(format!("couldn't read the session's usage: {e:#}")))?
            .map(|usage| {
                let call = koda_core::providers::TokenUsage {
                    prompt_tokens: usage.prompt_tokens,
                    completion_tokens: usage.completion_tokens,
                    cache_read_tokens: usage.cache_read_tokens,
                    cache_creation_tokens: usage.cache_creation_tokens,
                    thinking_tokens: usage.thinking_tokens,
                    stop_reason: String::new(),
                };
                crate::events::breakdown_of(&koda_core::engine::UsageTotals::of_call(
                    probe.as_ref(),
                    &call,
                ))
            });
        (!stored.is_empty()).then(|| {
            let by_agent = stored
                .iter()
                .map(|(agent, usage)| {
                    let call = koda_core::providers::TokenUsage {
                        prompt_tokens: usage.prompt_tokens,
                        completion_tokens: usage.completion_tokens,
                        cache_read_tokens: usage.cache_read_tokens,
                        cache_creation_tokens: usage.cache_creation_tokens,
                        thinking_tokens: usage.thinking_tokens,
                        stop_reason: String::new(),
                    };
                    let totals = koda_core::engine::UsageTotals {
                        api_calls: usage.api_calls,
                        ..koda_core::engine::UsageTotals::of_call(probe.as_ref(), &call)
                    };
                    (agent.clone(), crate::events::usage_of(&totals))
                })
                .collect();
            projector.restore_usage(by_agent, Some(config.max_context_tokens as u64), last)
        })
    } else {
        None
    };

    let (commands_tx, commands) = mpsc::unbounded_channel();
    let (engine_tx, engine_rx) = mpsc::channel(32);
    let sink = Arc::new(HostSink {
        session_id: id.clone(),
        events,
        open_requests,
        statuses: Arc::clone(&statuses),
        history: Some(history),
        // Koda answers itself only when nobody is there to ask.
        answers: (policy == ApprovalPolicy::Never).then(|| engine_tx.clone()),
        notices: engine_tx.clone(),
        state: Mutex::new(SinkState {
            projector,
            prompt: None,
            steers: VecDeque::new(),
            kinds: HashMap::new(),
            pending_end: None,
            learned_window: None,
            goal_turn: crate::goal::TurnActivity::default(),
            goal_budget: None,
            elicitations: HashMap::new(),
            agent_approvals: HashMap::new(),
            live_turn: None,
            settings: None,
            last_plan: None,
            last_diff: None,
            turn_running: false,
            status: koda_protocol::session::SessionStatus::Idle,
            cut: false,
            going_on: false,
            used_before: None,
            used: None,
        }),
    });
    // Sub-agents ask the client through the sink too.
    session.agent.tools.set_approver(Arc::new(HostApprover {
        sink: Arc::downgrade(&sink),
    }));
    // Background agents' token usage reaches the session through it too.
    let session_sink: Arc<dyn EngineSink> = sink.clone();
    session
        .agent
        .tools
        .set_session_sink(Arc::downgrade(&session_sink));
    // The session's MCP servers ask the client for input through the sink.
    if let Some(mcp) = session.mcp() {
        mcp.read().await.set_elicitor(Arc::new(HostElicitor {
            sink: Arc::downgrade(&sink),
        }));
    }
    // Sub-agents' status goes out as it changes, not only between the
    // turn's model calls.
    session.attach_event_sink(Arc::clone(&sink) as Arc<dyn EngineSink>);
    sink.set_settings(settings);
    Ok(OpenSession {
        session: described,
        commands: commands_tx,
        handles: SessionHandles {
            project_root: session.agent.project_root.clone(),
            agent: Arc::clone(&session.agent),
            mcp: mcp.clone(),
        },
        task: SessionTask {
            session,
            config,
            config_file: context_file,
            alias: alias.map(str::to_string),
            pending_settings: Vec::new(),
            mcp,
            reload_mcp: false,
            sink,
            engine_tx,
            engine_rx,
            commands,
            waiting: None,
            strikes: crate::goal::Strikes::default(),
            held: false,
            folder_instructions: std::collections::HashSet::new(),
            check: None,
            checkin: crate::goal::CheckIn::default(),
            turns,
            starts_memory_pass: starts_memory_pass(&origin, &stored),
            _writer: writer,
        },
        restored_usage,
    })
}

/// The task that owns one session.
pub(crate) struct SessionTask {
    session: KodaSession,
    config: KodaConfig,
    /// The config file, for an MCP reload.
    config_file: koda_config::ConfigFile,
    /// The alias the model was chosen by, if any.
    alias: Option<String>,
    /// `session/settings/update`s that arrived during the turn, applied
    /// once it has ended.
    pending_settings: Vec<SessionSettingsUpdateParams>,
    /// The session's MCP servers. Kept here, not read from the agent, which
    /// a front end may share with a later session.
    mcp: Option<SharedMcpManager>,
    /// A `config/mcpServer/reload` arrived during the turn.
    reload_mcp: bool,
    sink: Arc<HostSink>,
    engine_tx: mpsc::Sender<EngineCommand>,
    engine_rx: mpsc::Receiver<EngineCommand>,
    commands: mpsc::UnboundedReceiver<SessionCommand>,
    /// A command read while deciding whether to go on with the goal: it
    /// comes first.
    waiting: Option<SessionCommand>,
    /// The counts that block the session's goal.
    strikes: crate::goal::Strikes,
    /// The last turn was interrupted: the goal waits for the user, as Claude
    /// Code's does, until a turn they start ends or they change the goal.
    held: bool,
    /// The subfolders' instruction files already sent with a mentioned file,
    /// each sent once while the session is open.
    folder_instructions: std::collections::HashSet<std::path::PathBuf>,
    /// What the goal evaluator said remains after the last turn, for the
    /// next turn on the goal.
    check: Option<String>,
    /// The goal waiting on background commands, and when to check in.
    checkin: crate::goal::CheckIn,
    /// The host, told of this session's turns.
    turns: Arc<dyn TurnWatch>,
    /// Whether a user's turn here starts a memory pass
    /// ([`starts_memory_pass`]).
    starts_memory_pass: bool,
    /// This process's hold on the session, released once the task has
    /// ended and its turns are stored.
    _writer: koda_state::writer_lock::WriterLockGuard,
}

impl SessionTask {
    /// Read commands until told to stop or the host is gone, then stop the
    /// session's MCP servers.
    /// The session's sink, for ending its turn if its task fails.
    pub(crate) fn sink(&self) -> Arc<HostSink> {
        Arc::clone(&self.sink)
    }

    pub(crate) async fn run(mut self) {
        // Every line logged for this session, by the host or the engine,
        // carries its id: the log database files it under the session.
        let span = tracing::info_span!("session", session_id = %self.session.id);
        tracing::Instrument::instrument(self.serve(), span).await;
        if let Some(mcp) = &self.mcp {
            mcp.write().await.shutdown().await;
        }
        // Everything sent is stored before the writer lock goes with `self`,
        // as Codex keeps a thread owned until its file work has finished.
        self.sink.flush_history().await;
    }

    async fn serve(&mut self) {
        loop {
            let command = match self.waiting.take() {
                Some(command) => command,
                None => {
                    // While the model's background commands run, look in on
                    // them: an exit starts a turn that tells the model.
                    let watching =
                        self.background().any_working() || self.background().has_notices();
                    tokio::select! {
                        command = self.commands.recv() => match command {
                            Some(command) => command,
                            None => return,
                        },
                        () = tokio::time::sleep(WATCH_EVERY), if watching => {
                            if let Some(next) = self.wake().await
                                && !self.follow(next).await
                            {
                                return;
                            }
                            continue;
                        }
                    }
                }
            };
            let next = match command {
                SessionCommand::StartTurn { params, reply } => self.turn(params, reply).await,
                SessionCommand::StartReview { params, reply } => self.review(params, reply).await,
                SessionCommand::Compact { reply } => self.compact(reply).await,
                SessionCommand::ReadContext { reply } => {
                    let measured = self.session.context_breakdown(&self.config).await;
                    let _ = reply.send(match measured {
                        Ok(measured) => context_answer(self.sink.context(Some(measured))),
                        Err(e) => Err(internal(format!("couldn't measure the context: {e:#}"))),
                    });
                    Next::Idle
                }
                SessionCommand::Rewind {
                    before_turn_id,
                    reply,
                } => {
                    let _ =
                        reply.send(self.rewind(&before_turn_id).await.and_then(|()| {
                            to_json(koda_protocol::session::SessionRevertResponse {})
                        }));
                    Next::Idle
                }
                // A stop for the turn that has just ended, which ended as
                // the user stopped it: it still hands the session back, so
                // a goal waits for the user, as it does when the stop is
                // read first. Which of the two was read first is chance.
                SessionCommand::Interrupt { params, reply } => {
                    let latest = self.sink.live_turn().map(|live| live.turn().id);
                    if latest.as_deref() == Some(params.turn_id.as_str()) {
                        self.held = true;
                    }
                    let _ = reply.send(Err(invalid("no active turn to interrupt")));
                    Next::Idle
                }
                SessionCommand::Steer { reply, .. } => {
                    let _ = reply.send(Err(invalid("no active turn to steer")));
                    Next::Idle
                }
                SessionCommand::Respond { id, result } => {
                    // Only an MCP server's request outlives a turn.
                    if self.sink.answer(&id, result).is_some() {
                        tracing::debug!("an answer to request {id} arrived after its turn");
                    }
                    Next::Idle
                }
                SessionCommand::ReloadMcp { done } => {
                    self.reload_mcp_now().await;
                    drop(done);
                    Next::Idle
                }
                SessionCommand::FlushHistory { done } => {
                    self.sink.flush_history().await;
                    let _ = done.send(self.sink.live_turn());
                    Next::Idle
                }
                #[cfg(test)]
                SessionCommand::Panic => panic!("a test's panic"),
                SessionCommand::Join { token, reply } => {
                    let joined = join(&self.sink, &self.session.db, &self.session.id, token).await;
                    let _ = reply.send(joined);
                    Next::Idle
                }
                SessionCommand::Named { name, done } => {
                    self.session.title_set = true;
                    let stored = self
                        .session
                        .db
                        .set_session_title(&self.session.id, &name)
                        .await;
                    let _ = done.send(stored.map_err(|e| format!("{e:#}")));
                    Next::Idle
                }
                SessionCommand::UpdateSettings { params, reply } => {
                    match self.update_settings(params).await {
                        Ok(()) => {
                            let _ = reply.send(to_json(SessionSettingsUpdateResponse {}));
                            self.report_settings();
                        }
                        Err(error) => {
                            let _ = reply.send(Err(error));
                        }
                    }
                    Next::Idle
                }
                SessionCommand::Goal { request, reply } => {
                    self.goal_request(request, reply).await;
                    Next::Idle
                }
                SessionCommand::Shutdown { .. } => return,
            };
            // A command answered between a goal's turns, such as a client
            // asking for the goal or the turn list, goes first; then the
            // goal goes on, as it would have without the command.
            if !self.follow(next).await {
                return;
            }
        }
    }

    /// Answer a goal request while no turn runs.
    async fn goal_request(&mut self, request: GoalRequest, reply: oneshot::Sender<Answer>) {
        if !matches!(request, GoalRequest::Get) {
            self.strikes.reset();
            self.held = false;
            self.check = None;
        }
        let set = goal_request(
            &self.session.db,
            &self.session.id,
            &self.sink,
            request,
            reply,
            self.config.max_goal_token_budget,
        )
        .await;
        let Some(set) = set else {
            return;
        };
        // A session started with a goal is named by it, as by a first prompt.
        if !self.session.title_set {
            self.session.title_set = true;
            let title: String = set.goal.objective.chars().take(50).collect();
            let _ = self
                .session
                .db
                .set_session_title(&self.session.id, &title)
                .await;
        }
    }

    /// The model's background commands.
    fn background(&self) -> &koda_core::tools::bg_process::BgRegistry {
        &self.session.agent.tools.bg_registry
    }

    /// A pending client command, read ahead so it goes first; `false` when
    /// the host is gone.
    fn peek_command(&mut self) -> bool {
        if self.waiting.is_none() {
            match self.commands.try_recv() {
                Ok(command) => self.waiting = Some(command),
                Err(mpsc::error::TryRecvError::Disconnected) => return false,
                Err(mpsc::error::TryRecvError::Empty) => {}
            }
        }
        true
    }

    /// While idle: a turn that tells the model its background commands
    /// exited, as Claude Code starts one when a background task finishes;
    /// or, on a goal they've kept waiting, a check-in on them.
    async fn wake(&mut self) -> Option<Next> {
        if !self.peek_command() || self.waiting.is_some() {
            return None;
        }
        if self.background().has_notices() {
            let turn_id = uuid::Uuid::new_v4().to_string();
            return Some(self.run_turn(turn_id, Work::Wake).await);
        }
        self.check_in().await
    }

    /// Check in on background commands that have kept the goal waiting
    /// past its check-in time, as Claude Code does: the goal's turn, with
    /// the running commands listed first.
    async fn check_in(&mut self) -> Option<Next> {
        if !self.goal_may_run() {
            return None;
        }
        let interval = self.config.goal_checkin?;
        let waited = self.checkin.due(interval)?;
        let goal = self.active_goal().await?;
        let running: Vec<_> = self
            .background()
            .snapshot()
            .into_iter()
            .filter(|process| {
                process.spawner.is_none()
                    && process.status == koda_core::tools::bg_process::BgProcessStatus::Running
            })
            .collect();
        if running.is_empty() {
            return None;
        }
        let last = self.checkin.checked_in(interval);
        let message = format!(
            "{}\n\n{}",
            crate::goal::checkin_message(&running, waited, last),
            self.continuation(&goal)
        );
        self.start_goal_turn(&message).await
    }

    /// Whether Koda may start a turn on the goal by itself now.
    fn goal_may_run(&self) -> bool {
        self.config.goals && !self.held && self.session.mode != koda_core::trust::TrustMode::Plan
    }

    /// The session's goal, if it is active.
    async fn active_goal(&self) -> Option<koda_core::goal::Goal> {
        match self.session.db.get_goal(&self.session.id).await {
            Ok(Some(goal)) if goal.status == koda_core::goal::GoalStatus::Active => Some(goal),
            Ok(_) => None,
            Err(e) => {
                tracing::warn!("couldn't read the session's goal: {e:#}");
                None
            }
        }
    }

    /// What starts a turn Koda runs on the goal by itself, by its judge.
    fn continuation(&self, goal: &koda_core::goal::Goal) -> String {
        match self.config.goal_judge {
            koda_config::GoalJudge::Model => koda_core::goal::continuation_message(goal),
            koda_config::GoalJudge::Evaluator => {
                koda_core::goal::evaluated_continuation_message(goal, self.check.as_deref())
            }
        }
    }

    /// Save `message`, unseen by clients, and run the goal's turn on it.
    async fn start_goal_turn(&mut self, message: &str) -> Option<Next> {
        if let Err(e) = self
            .session
            .db
            .insert_message(
                &self.session.id,
                &Role::User,
                Some(message),
                None,
                None,
                None,
            )
            .await
        {
            tracing::warn!("couldn't start a turn on the goal: {e:#}");
            return None;
        }
        let turn_id = uuid::Uuid::new_v4().to_string();
        Some(self.run_turn(turn_id, Work::Goal).await)
    }

    /// Start a turn on the session's goal, if it is active, nothing waits
    /// and the user didn't just interrupt: Codex's continuation when a
    /// thread goes idle.
    async fn continue_goal(&mut self) -> Option<Next> {
        // A client's command goes first; with the host gone, nothing starts.
        if !self.goal_may_run() || !self.peek_command() || self.waiting.is_some() {
            return None;
        }
        let goal = self.active_goal().await?;
        // A background command still running holds the goal, as Claude
        // Code's waits for background work: its exit starts a turn, and the
        // goal goes on after it. A check-in catches one that hangs.
        if self.background().any_working() {
            self.checkin.wait();
            return None;
        }
        self.checkin.done_waiting();
        let message = self.continuation(&goal);
        self.start_goal_turn(&message).await
    }

    /// Run the compactions that turns ended asking for. Returns whether the
    /// task goes on.
    async fn follow(&mut self, mut next: Next) -> bool {
        loop {
            self.apply_pending_settings().await;
            if std::mem::take(&mut self.reload_mcp) {
                self.reload_mcp_now().await;
            }
            next = match next {
                Next::Idle => match self.continue_goal().await {
                    Some(next) => next,
                    None => return true,
                },
                Next::Stop => return false,
                Next::Compact(reply) => self.compact(reply).await,
            };
        }
    }

    /// Apply a `session/settings/update`: check it, then change the model
    /// (probing its window), the effort and the mode, and record them with
    /// the session.
    async fn update_settings(
        &mut self,
        params: SessionSettingsUpdateParams,
    ) -> Result<(), ErrorObject> {
        crate::settings::check_update(
            &self.config,
            params.model.as_deref(),
            params.effort.as_deref(),
        )?;
        let mut next = self.config.clone();
        let mut alias = self.alias.clone();
        let model_changed = match params.model.as_deref() {
            Some(model) => {
                let (on_model, by) = on_model(&next, model).await?;
                next = on_model;
                alias = by;
                true
            }
            None => false,
        };
        if let Some(effort) = params.effort {
            next.model_settings.reasoning_effort = Some(effort);
        }
        let id = self.session.id.clone();
        if model_changed {
            self.session
                .db
                .set_session_model(
                    &id,
                    &next.provider_type.to_string(),
                    &next.base_url,
                    alias.as_deref().unwrap_or(&next.model),
                )
                .await
                .map_err(|e| internal(format!("couldn't record the model: {e:#}")))?;
            self.session.update_provider(&next);
        }
        if let Some(asked) = params.mode {
            self.session.mode = asked;
            self.session
                .db
                .set_session_mode(&id, asked.as_str())
                .await
                .map_err(|e| internal(format!("couldn't record the mode: {e:#}")))?;
        }
        self.config = next;
        self.alias = alias;
        Ok(())
    }

    /// Bring the session's MCP servers in line with the stored ones.
    async fn reload_mcp_now(&mut self) {
        let Some(mcp) = &self.mcp else {
            return;
        };
        match crate::mcp::configured(&self.config_file) {
            Ok(servers) => koda_core::mcp::McpManager::reconcile(mcp, servers).await,
            Err(error) => tracing::warn!("MCP reload: {}", error.message),
        }
    }

    /// Apply the updates that arrived during the turn. They were checked
    /// when they arrived; one that fails now is logged.
    async fn apply_pending_settings(&mut self) {
        let pending = std::mem::take(&mut self.pending_settings);
        let any = !pending.is_empty();
        for params in pending {
            if let Err(error) = self.update_settings(params).await {
                tracing::warn!("a settings update after the turn failed: {}", error.message);
            }
        }
        if any {
            self.report_settings();
        }
    }

    /// Send `session/settings/updated` with the settings as they are now.
    fn report_settings(&self) {
        let settings =
            crate::settings::report(&self.config, self.alias.as_deref(), self.session.mode);
        self.sink.notify(ServerNotification::SessionSettingsUpdated(
            SessionSettingsUpdatedNotification {
                session_id: self.session.id.clone(),
                session_settings: settings,
            },
        ));
    }

    /// Compact the session as a turn of its own, answering `reply` first.
    /// `session/revert`: the turn's starting point, as it stored it, and
    /// everything from there taken out of the history.
    async fn rewind(&mut self, before_turn_id: &str) -> Result<(), ErrorObject> {
        use koda_state::session_store::{MessageBoundary, REWIND_KIND, SessionStore};
        // What the client was sent is stored first, so none of it lands
        // after the rewind.
        self.sink.flush_history().await;
        let id = &self.session.id;
        let records = self
            .session
            .db
            .load_turn_records(id)
            .await
            .map_err(|e| internal(format!("couldn't read the session's turns: {e:#}")))?;
        let boundary = records
            .iter()
            .find(|r| r.turn_id == before_turn_id && r.kind == REWIND_KIND)
            .and_then(|r| serde_json::from_str::<MessageBoundary>(&r.payload).ok());
        let Some(boundary) = boundary else {
            let known = records.iter().any(|r| r.turn_id == before_turn_id);
            return Err(invalid(if known {
                format!(
                    "turn {before_turn_id} is from before Koda recorded where turns start, so it can't be rewound"
                )
            } else {
                format!("no turn {before_turn_id} in this session")
            }));
        };
        self.session
            .db
            .rewind(id, before_turn_id, boundary)
            .await
            .map_err(|e| invalid(format!("{e:#}")))?;
        // The latest turn went with the rewind: a later read or join
        // mustn't bring it back.
        self.sink.forget_latest_turn();
        Ok(())
    }

    /// Store where the session's messages stand as turn `turn_id` starts, so
    /// it can be rewound to before it (`session/revert`). `boundary` is the
    /// point taken before the prompt's message was stored, for a prompt.
    async fn mark_turn_start(
        &self,
        turn_id: &str,
        boundary: Option<koda_state::session_store::MessageBoundary>,
    ) {
        use koda_state::session_store::{REWIND_KIND, SessionStore, TurnRecord};
        let boundary = match boundary {
            Some(boundary) => boundary,
            None => match self.session.db.message_boundary(&self.session.id).await {
                Ok(boundary) => boundary,
                Err(e) => {
                    tracing::warn!("couldn't note where turn {turn_id} starts: {e:#}");
                    return;
                }
            },
        };
        let record = TurnRecord {
            turn_id: turn_id.to_string(),
            kind: REWIND_KIND.to_string(),
            payload: serde_json::to_string(&boundary).unwrap_or_default(),
        };
        if let Err(e) = self
            .session
            .db
            .append_turn_records(&self.session.id, &[record])
            .await
        {
            tracing::warn!("couldn't note where turn {turn_id} starts: {e:#}");
        }
    }

    /// Start a review (`review/start`), answering `reply` once its turn is
    /// named, as Codex's `review_start`: the target checked as Codex checks
    /// it, the reviewer's config resolved, then the turn run.
    async fn review(
        &mut self,
        params: koda_protocol::review::ReviewStartParams,
        reply: oneshot::Sender<Answer>,
    ) -> Next {
        // `delivery` has one value, `inline`: the review runs here.
        let koda_protocol::review::ReviewStartParams {
            session_id, target, ..
        } = params;
        let target = match target.validated() {
            Ok(target) => target,
            Err(why) => {
                let _ = reply.send(Err(invalid(why)));
                return Next::Idle;
            }
        };
        let reviewer = match self.reviewer_config().await {
            Ok(reviewer) => reviewer,
            Err(error) => {
                let _ = reply.send(Err(error));
                return Next::Idle;
            }
        };
        let turn_id = uuid::Uuid::new_v4().to_string();
        let _ = reply.send(to_json(koda_protocol::review::ReviewStartResponse {
            turn: Turn {
                id: turn_id.clone(),
                status: TurnStatus::InProgress,
                error: None,
                usage: None,
                duration_ms: None,
                started_at: None,
                completed_at: None,
                items: Vec::new(),
            },
            review_session_id: session_id,
        }));
        self.run_turn(
            turn_id,
            Work::Review {
                target,
                reviewer: Box::new(reviewer),
            },
        )
        .await
    }

    /// The config a review's reviewer starts from: the session's, on the
    /// config file's `review_model` when it names one, as Codex's
    /// `review_model` (an id or an alias, on the session's provider).
    async fn reviewer_config(&self) -> Result<KodaConfig, ErrorObject> {
        let review_model = match crate::config_file::load(&self.config_file) {
            Ok(loaded) => loaded.config.review_model.clone(),
            Err(error) => {
                tracing::warn!(
                    "couldn't read review_model, so the review runs on the session's model: {}",
                    error.message
                );
                None
            }
        };
        let Some(model) = review_model.filter(|model| !model.trim().is_empty()) else {
            return Ok(self.config.clone());
        };
        crate::settings::check_update(&self.config, Some(&model), None)
            .map_err(|error| invalid(format!("review_model: {}", error.message)))?;
        on_model(&self.config, &model)
            .await
            .map(|(config, _)| config)
    }

    async fn compact(&mut self, reply: oneshot::Sender<Answer>) -> Next {
        let _ = reply.send(to_json(SessionCompactStartResponse {}));
        let turn_id = uuid::Uuid::new_v4().to_string();
        self.run_turn(turn_id, Work::Compact).await
    }

    /// Start a turn on `params`, answering `reply` once it has started.
    async fn turn(&mut self, params: TurnStartParams, reply: oneshot::Sender<Answer>) -> Next {
        let TurnStartParams {
            input,
            client_user_message_id,
            mode,
            output_schema,
            ..
        } = params;
        if let Some(why) = output_schema
            .as_ref()
            .and_then(koda_core::output_schema::invalid_schema)
        {
            let _ = reply.send(Err(ErrorObject::new(
                codes::INVALID_PARAMS,
                format!("outputSchema isn't a JSON Schema Koda can check: {why}"),
            )));
            return Next::Idle;
        }
        // The model is sent the text parts in order, then what the other
        // parts add; the item keeps the parts as sent.
        let text = koda_protocol::turn::text_of(&input);
        let mut images: Vec<ImageData> = Vec::new();
        let mut mentions: Vec<String> = Vec::new();
        let mut skills: Vec<&str> = Vec::new();
        for part in &input {
            match part {
                UserInput::Text { .. } => {}
                UserInput::Image { url } => match koda_protocol::turn::data_url(url) {
                    Some((media_type, data)) => images.push(ImageData {
                        media_type: media_type.to_string(),
                        base64: data.to_string(),
                    }),
                    None => {
                        let _ = reply.send(Err(ErrorObject::new(
                            codes::INVALID_PARAMS,
                            "an image part's url must be a data: URL with base64 content",
                        )));
                        return Next::Idle;
                    }
                },
                UserInput::LocalImage { path } => {
                    use koda_core::tools::mention::Mentioned;
                    match self.session.agent.tools.read_mention(path).await {
                        Mentioned::Image(image) => images.push(image),
                        _ => {
                            let _ = reply.send(Err(ErrorObject::new(
                                codes::INVALID_PARAMS,
                                format!("{path} isn't an image Koda can read"),
                            )));
                            return Next::Idle;
                        }
                    }
                }
                UserInput::Skill { name, .. } => skills.push(name),
                UserInput::Mention { path, .. } => mentions.push(path.clone()),
            }
        }
        // Mentioned files are read here, on the host's machine, under the
        // Read tool's rules; the model gets them after the text.
        let message = self.with_mentions(&text, &mentions, &mut images).await;
        let message = self.with_skills(message, &text, &skills);
        let message = match &output_schema {
            Some(schema) => format!(
                "{message}\n\n{}",
                koda_core::output_schema::instruction(schema)
            ),
            None => message,
        };
        self.session.output_schema = output_schema;
        let images = (!images.is_empty()).then_some(images);
        if let Some(mode) = mode {
            let mode = core_mode(mode);
            // Said like any other change of settings: another client of
            // the session shows its mode too.
            let changed = mode != self.session.mode;
            self.session.mode = mode;
            if changed {
                self.report_settings();
            }
        }

        // The turn reads the conversation back from the database, so a
        // message that wasn't saved would be sent as nothing.
        let session_id = self.session.id.clone();
        // Where the history stands before the prompt, for `session/revert`.
        let boundary = {
            use koda_state::session_store::SessionStore;
            self.session.db.message_boundary(&session_id).await.ok()
        };
        if let Err(e) = self
            .session
            .db
            .insert_message(&session_id, &Role::User, Some(&message), None, None, None)
            .await
        {
            let _ = reply.send(Err(internal(format!(
                "couldn't save your message, so it wasn't sent: {e:#}"
            ))));
            return Next::Idle;
        }
        if !self.session.title_set {
            self.session.title_set = true;
            let title: String = text.chars().take(50).collect();
            let _ = self.session.db.set_session_title(&session_id, &title).await;
        }

        // Answered before the turn's first notification is produced.
        let turn_id = uuid::Uuid::new_v4().to_string();
        let _ = reply.send(to_json(TurnStartResponse {
            turn: Turn {
                id: turn_id.clone(),
                status: TurnStatus::InProgress,
                error: None,
                usage: None,
                duration_ms: None,
                started_at: None,
                completed_at: None,
                items: Vec::new(),
            },
        }));
        // As Codex starts its memory pass: after a user's turn with input
        // has started. Off unless the config turns it on.
        if self.starts_memory_pass && self.config.memories.generate_memories && !input.is_empty() {
            self.turns.user_turn(&self.session.id, &self.config);
        }
        self.sink
            .begin_turn(input, client_user_message_id.into_iter().collect());
        self.mark_turn_start(&turn_id, boundary).await;
        self.run_turn(turn_id, Work::Prompt(images)).await
    }

    /// `input` as the model is sent it: with each mentioned file's contents
    /// after it, or a directory's listing, or why it wasn't read, unless the
    /// config's `file_mentions` is off, when the model gets the paths to
    /// read itself, as Codex leaves them. Mentioned images join `images`.
    async fn with_mentions(
        &mut self,
        input: &str,
        mentions: &[String],
        images: &mut Vec<ImageData>,
    ) -> String {
        use koda_core::tools::mention::{Mentioned, mention_context};
        if mentions.is_empty() {
            return input.to_string();
        }
        if !self.config.file_mentions {
            let paths: Vec<&str> = mentions.iter().map(String::as_str).collect();
            return format!(
                "{input}\n\n(Mentioned, not attached; read them if you need them: {})",
                paths.join(", ")
            );
        }
        let mut read = Vec::new();
        let mut resources = Vec::new();
        for mention in mentions {
            if let Some((server, uri)) = self.resource_mention(mention).await {
                resources.push(self.read_resource(server, uri, images).await);
                continue;
            }
            match self.session.agent.tools.read_mention(mention).await {
                Mentioned::Image(image) => images.push(image),
                other => read.push((mention.clone(), other)),
            }
        }
        let mut message = match mention_context(&read) {
            Some(context) => format!("{input}\n\n{context}"),
            None => input.to_string(),
        };
        for resource in resources {
            message.push_str("\n\n");
            message.push_str(&resource);
        }
        for instructions in self.folder_instructions_for(mentions) {
            message.push_str("\n\n");
            message.push_str(&instructions);
        }
        message
    }

    /// An `@server:uri` mention's server and URI, as Claude Code names an
    /// MCP resource: one of the session's connected servers, a colon, and a
    /// URI with a scheme. Anything else is a path.
    async fn resource_mention<'a>(&self, path: &'a str) -> Option<(&'a str, &'a str)> {
        let (server, uri) = path.split_once(':')?;
        if !uri.contains("://") {
            return None;
        }
        let mcp = self.mcp.as_ref()?;
        mcp.read()
            .await
            .is_connected(server)
            .then_some((server, uri))
    }

    /// Read MCP resource `uri` from `server` for the model, as Claude Code
    /// attaches a mentioned resource: its text, marked as data, as MCP
    /// results are; an image goes with the turn's images.
    async fn read_resource(&self, server: &str, uri: &str, images: &mut Vec<ImageData>) -> String {
        use koda_core::mcp::client::ResourceContent;
        /// The most of a resource's text sent, as Read's own cap keeps a
        /// mention from filling the window.
        const MAX_CHARS: usize = 100_000;
        let open = format!("<resource server=\"{server}\" uri=\"{uri}\">");
        let Some(mcp) = self.mcp.as_ref() else {
            return format!("{open}\nNo MCP servers.\n</resource>");
        };
        let contents = match mcp.read().await.read_resource(server, uri).await {
            Ok(contents) => contents,
            Err(e) => return format!("{open}\nNot read: {e:#}\n</resource>"),
        };
        let mut parts = Vec::new();
        for content in contents {
            match content {
                ResourceContent::Text { text, .. } => {
                    let total = text.chars().count();
                    let mut text: String = text.chars().take(MAX_CHARS).collect();
                    if total > MAX_CHARS {
                        text.push_str(&format!("\n[Cut at {MAX_CHARS} of {total} characters.]"));
                    }
                    parts.push(koda_core::untrusted::wrap(
                        &format!("{server}:{uri}"),
                        &text,
                    ));
                }
                ResourceContent::Blob {
                    mime_type: Some(mime),
                    blob,
                } if mime.starts_with("image/") => {
                    images.push(ImageData {
                        media_type: mime.clone(),
                        base64: blob,
                    });
                    parts.push(format!("An image ({mime}), attached."));
                }
                ResourceContent::Blob { mime_type, blob } => parts.push(format!(
                    "Binary content ({}, about {} bytes), not attached.",
                    mime_type.as_deref().unwrap_or("unknown type"),
                    blob.len() / 4 * 3
                )),
            }
        }
        if parts.is_empty() {
            parts.push("It's empty.".to_string());
        }
        format!("{open}\n{}\n</resource>", parts.join("\n"))
    }

    /// The instruction files of the subfolders holding the mentioned paths
    /// that this session hasn't sent yet, as Claude Code adds the `CLAUDE.md`
    /// of an `@` file's folder and the folders above it: root first, each
    /// once.
    fn folder_instructions_for(&mut self, mentions: &[String]) -> Vec<String> {
        let root = self.session.agent.project_root.clone();
        let shown_root = root.canonicalize().unwrap_or_else(|_| root.clone());
        let mut found = Vec::new();
        for mention in mentions {
            let path = std::path::Path::new(mention);
            for file in koda_core::memory::nested_instruction_files(&root, path) {
                if !self.folder_instructions.insert(file.clone()) {
                    continue;
                }
                let Ok(content) = std::fs::read_to_string(&file) else {
                    continue;
                };
                let shown = file.strip_prefix(&shown_root).unwrap_or(&file);
                let folder = shown.parent().unwrap_or(shown);
                found.push(koda_core::prompt::folder_instructions_context(
                    &shown.display().to_string(),
                    &folder.display().to_string(),
                    &content,
                ));
            }
        }
        found
    }

    /// `message` with the instructions of each skill the user named after it,
    /// as Codex sends a `$name` skill: those picked (`skill` parts), then each
    /// `$name` in `input` that names one. A model-only skill
    /// (`user_invocable: false`) isn't the user's to load, and a `$name` that
    /// names no skill stays text.
    fn with_skills(&self, message: String, input: &str, picked: &[&str]) -> String {
        let registry = &self.session.agent.tools.skill_registry;
        let mut names: Vec<&str> = picked.to_vec();
        for name in koda_core::skills::mentioned_names(input) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let blocks: Vec<String> = names
            .into_iter()
            .filter_map(|name| registry.get(name))
            .filter(|skill| skill.meta.user_invocable)
            .map(koda_core::skills::mention_block)
            .collect();
        if blocks.is_empty() {
            return message;
        }
        format!("{message}\n\n{}", blocks.join("\n\n"))
    }

    /// Run a turn to its end, reading the client's commands meanwhile.
    async fn run_turn(&mut self, turn_id: String, work: Work) -> Next {
        self.turns.turn_starting();
        // A prompt's turn marked its start before its message was stored.
        if !matches!(work, Work::Prompt(_)) {
            self.mark_turn_start(&turn_id, None).await;
        }
        // A compaction and a review aren't the model's turn on the
        // conversation: neither takes steering text, as Codex's refuse it,
        // nor counts toward the goal.
        let unsteerable = match work {
            Work::Compact => Some("cannot steer a compact turn"),
            Work::Review { .. } => Some("cannot steer a review turn"),
            _ => None,
        };
        let steerable = unsteerable.is_none();
        let compacting = matches!(work, Work::Compact);
        // The goal as the turn starts, whose turns are counted toward it.
        let automatic = matches!(work, Work::Goal);
        // Only a turn the user started lifts an interrupt's hold on the goal.
        let users = matches!(work, Work::Prompt(_));
        let goal_before = if steerable && self.config.goals {
            self.session
                .db
                .get_goal(&self.session.id)
                .await
                .inspect_err(|e| tracing::warn!("couldn't read the session's goal: {e:#}"))
                .ok()
                .flatten()
        } else {
            None
        };
        let budget = goal_before
            .as_ref()
            .filter(|goal| goal.status == koda_core::goal::GoalStatus::Active)
            .and_then(crate::goal::BudgetWatch::new);
        self.sink.begin_goal_turn(budget);
        let cancel = self.session.cancel_token().child_token();
        // `session/compact/start` during the turn: it stops, and the
        // compaction runs once it has.
        let mut compact_next: Option<oneshot::Sender<Answer>> = None;
        let mut interrupts = Vec::new();
        // Told when the turn has stopped: dropped as this returns.
        let mut closing: Vec<oneshot::Sender<()>> = Vec::new();
        let mut keep_running = true;
        let Self {
            session,
            config,
            sink,
            engine_tx,
            engine_rx,
            commands,
            pending_settings,
            reload_mcp,
            strikes,
            held,
            check,
            checkin,
            turns,
            ..
        } = self;
        // For `session/name/set` during the turn, which holds the session.
        let (db, session_id) = (session.db.clone(), session.id.clone());
        let mut work = Some(work);
        let result = loop {
            let result = {
                // The turn's error, if it returned one, as text.
                let mut turn: std::pin::Pin<
                    Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>,
                > = match work.take() {
                    Some(Work::Compact) => {
                        let run = session.compact_as(
                            turn_id.clone(),
                            config,
                            sink.as_ref(),
                            Some(cancel.clone()),
                        );
                        Box::pin(async move { run.await.map_err(|e| format!("{e:#}")) })
                    }
                    Some(Work::Review { target, reviewer }) => {
                        let run = session.review_as(
                            turn_id.clone(),
                            config,
                            *reviewer,
                            target,
                            sink.as_ref(),
                            Some(cancel.clone()),
                        );
                        Box::pin(async move { run.await.map_err(|e| format!("{e:#}")) })
                    }
                    // A prompt's turn, the goal's, one for background exits, or
                    // (the second time round) this turn going on with steering
                    // text that came as it ended.
                    started => {
                        let images = match started {
                            Some(Work::Prompt(images)) => images,
                            _ => None,
                        };
                        let run = session.run_turn_as(
                            turn_id.clone(),
                            config,
                            images,
                            sink.as_ref(),
                            engine_rx,
                            Some(cancel.clone()),
                        );
                        Box::pin(async move { run.await.map_err(|e| format!("{e:#}")) })
                    }
                };
                loop {
                    tokio::select! {
                                        result = &mut turn => break result,
                                        command = commands.recv(), if keep_running => match command {
                                            Some(SessionCommand::StartTurn { reply, .. } | SessionCommand::StartReview { reply, .. }) => {
                                                let _ = reply.send(Err(invalid("a turn is already running")));
                                            }
                                            Some(SessionCommand::Interrupt { params, reply }) => {
                                                if params.turn_id == turn_id {
                                                    cancel.cancel();
                                                    interrupts.push(reply);
                                                } else {
                                                    let _ = reply.send(Err(invalid(format!(
                                                        "expected active turn id {} but found {turn_id}",
                                                        params.turn_id
                                                    ))));
                                                }
                                            }
                                            Some(SessionCommand::Steer { params, reply }) => {
                                                if let Some(why) = unsteerable {
                                                    let _ = reply.send(Err(invalid(why)));
                                                    continue;
                                                }
                                                if params.expected_turn_id != turn_id {
                                                    let _ = reply.send(Err(invalid(format!(
                                                        "expected active turn id {} but found {turn_id}",
                                                        params.expected_turn_id
                                                    ))));
                                                    continue;
                                                }
                                                // Steering reaches the model as text.
                                                if params
                                                    .input
                                                    .iter()
                                                    .any(|part| !matches!(part, UserInput::Text { .. }))
                                                {
                                                    let _ = reply.send(Err(ErrorObject::new(
                                                        codes::INVALID_PARAMS,
                                                        "turn/steer takes text parts only; send images, mentions \
                                                         and skills with turn/start",
                                                    )));
                                                    continue;
                                                }
                                                let text = koda_protocol::turn::text_of(&params.input);
                                                // `try_send`: the turn isn't polled while this arm
                                                // runs, so waiting for room could wait forever.
                                                let queued = engine_tx.try_send(EngineCommand::QueueNext { text });
                                                if queued.is_ok() {
                                                    sink.queue_steer(params.client_user_message_id);
                                                }
                                                let _ = reply.send(match queued {
                                                    Ok(()) => to_json(TurnSteerResponse {
                                                        turn_id: turn_id.clone(),
                                                    }),
                                                    Err(_) => Err(internal("the turn's input is full; try again")),
                                                });
                                            }
                                            // Replaces the running turn, a review's too,
                                            // as Codex's `thread/compact/start` does.
                                            Some(SessionCommand::Compact { reply }) => {
                                                if compacting || compact_next.is_some() {
                                                    let _ = reply.send(Err(invalid("a compaction is already running")));
                                                } else {
                                                    cancel.cancel();
                                                    compact_next = Some(reply);
                                                }
                                            }
                                            Some(SessionCommand::Rewind { reply, .. }) => {
                                                let _ = reply.send(Err(invalid(
                                                    "a turn is running; stop it before rewinding",
                                                )));
                                            }
                                            // The turn holds the session: as its latest call measured it.
                                            Some(SessionCommand::ReadContext { reply }) => {
                                                let _ = reply.send(context_answer(sink.context(None)));
                                            }
                                            Some(SessionCommand::Respond { id, result }) => {
                                                if let Some(command) = sink.answer(&id, result)
                                                    && engine_tx.try_send(command).is_err()
                                                {
                                                    tracing::warn!("the turn's input is full; an answer was lost");
                                                }
                                            }
                                            // Checked now, applied once the turn has ended.
                                            Some(SessionCommand::UpdateSettings { params, reply }) => {
                                                let checked = crate::settings::check_update(
                                                    config,
                                                    params.model.as_deref(),
                                                    params.effort.as_deref(),
                                                )
                    ;
                                                match checked {
                                                    Ok(_) => {
                                                        pending_settings.push(params);
                                                        let _ = reply.send(to_json(SessionSettingsUpdateResponse {}));
                                                    }
                                                    Err(error) => {
                                                        let _ = reply.send(Err(error));
                                                    }
                                                }
                                            }
                                            // Answered now. A new objective is told to the turn
                                            // at its next step; a pause or clear lets it end.
                                            Some(SessionCommand::Goal { request, reply }) => {
                                                if !matches!(request, GoalRequest::Get) {
                                                    strikes.reset();
                                                }
                                                if let Some(set) =
                                                    goal_request(&db, &session_id, sink, request, reply, config.max_goal_token_budget).await
                                                    && set.objective_changed
                                                    && set.goal.status == koda_core::goal::GoalStatus::Active
                                                {
                                                    let text = koda_core::goal::objective_updated_message(&set.goal);
                                                    if engine_tx.try_send(EngineCommand::Notice { text }).is_err() {
                                                        tracing::warn!("the turn's input is full; the new objective waits for the next turn");
                                                    }
                                                }
                                            }
                                            // The running turn keeps its servers.
                                            Some(SessionCommand::ReloadMcp { done }) => {
                                                *reload_mcp = true;
                                                drop(done);
                                            }
                                            // The writer runs on a task of its own, so the turn
                                            // only pauses while its queued records are stored.
                                            Some(SessionCommand::FlushHistory { done }) => {
                                                sink.flush_history().await;
                                                let _ = done.send(sink.live_turn());
                                            }
                                            #[cfg(test)]
                                            Some(SessionCommand::Panic) => panic!("a test's panic"),
                                            // The turn pauses only while its stored turns are
                                            // read; the joiner then follows it from here.
                                            Some(SessionCommand::Join { token, reply }) => {
                                                let _ = reply.send(join(sink, &db, &session_id, token).await);
                                            }
                                            // This turn's prompt has titled the session already.
                                            Some(SessionCommand::Named { name, done }) => {
                                                let stored = db.set_session_title(&session_id, &name).await;
                                                let _ = done.send(stored.map_err(|e| format!("{e:#}")));
                                            }
                                            // Told to stop, or the host is gone: stop the turn and
                                            // let it wind down. It bounds that itself.
                                            Some(SessionCommand::Shutdown { done }) => {
                                                cancel.cancel();
                                                keep_running = false;
                                                closing.extend(done);
                                            }
                                            None => {
                                                cancel.cancel();
                                                keep_running = false;
                                            }
                                        },
                                    }
                }
            };
            // Steering text the engine never took. Koda answered each
            // `turn/steer` as accepted, so on a turn that completed the text
            // isn't dropped: the turn goes on with it, its end not yet said,
            // as a Codex turn with input pending doesn't finish. The engine
            // looks for steering text a last time before its final work (a
            // goal's check, a compaction), and text that came during that
            // was left here.
            let left = session.take_queued_steers(engine_rx);
            let goes_on = !left.is_empty()
                && result.is_ok()
                && steerable
                && keep_running
                && compact_next.is_none()
                && interrupts.is_empty()
                && !cancel.is_cancelled()
                && sink.go_on();
            if !goes_on {
                // A turn that was stopped or failed delivers nothing more:
                // the client sees no item for the text and has it to send
                // again, as Codex drops pending input on an interrupt. Left
                // in the channel, it would go out with the next prompt.
                break result;
            }
            // Back where the engine's first step takes it from; just
            // emptied, the channel has room.
            for text in left {
                if engine_tx
                    .try_send(EngineCommand::QueueNext { text })
                    .is_err()
                {
                    tracing::warn!("the turn's input is full; steering text was lost");
                }
            }
        };
        let error = result.err().inspect(|e| {
            tracing::warn!("turn {turn_id} ended with an error: {e}");
        });
        sink.end_turn(error).await;
        turns.turn_ended();
        // What the turn did counts toward the session's goal.
        if steerable && config.goals {
            let activity = sink.take_goal_turn();
            *check = activity.check.clone();
            match crate::goal::after_turn(
                &db,
                &session_id,
                goal_before.as_ref(),
                automatic,
                &activity,
                strikes,
            )
            .await
            {
                Ok(Some(goal)) => sink.goal_updated(Some(turn_id.clone()), &goal),
                Ok(None) => {}
                Err(e) => tracing::warn!("couldn't count the turn toward the goal: {e:#}"),
            }
            // Turns that only answer, as Claude Code stops a goal loop that
            // makes no tool call: the goal stays, and waits for the user.
            if let Some(turns) = strikes.take_stalled() {
                *held = true;
                sink.notify(ServerNotification::SessionGoalHeld(
                    koda_protocol::goal::SessionGoalHeldNotification {
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        turns: u32::from(turns),
                    },
                ));
            }
        }
        // An interrupt hands the session back to the user: the goal stays
        // as it is, and goes on after the next turn they start. A turn Koda
        // started for a background exit leaves the hold as it was.
        if !interrupts.is_empty() {
            *held = true;
        } else if users {
            *held = false;
            checkin.user_turn();
        }
        for reply in interrupts {
            let _ = reply.send(to_json(TurnInterruptResponse {}));
        }
        // A window the server stated in an overflow error holds for the
        // session's next turns too.
        if let Some(tokens) = sink.take_learned_window() {
            config.max_context_tokens = tokens;
            config.model_settings.max_context_tokens = tokens;
        }
        match compact_next {
            _ if !keep_running => Next::Stop,
            Some(reply) => Next::Compact(reply),
            None => Next::Idle,
        }
    }
}

/// What a turn does.
enum Work {
    /// Answer the prompt just saved, with these images.
    Prompt(Option<Vec<ImageData>>),
    /// Go on with the session's goal, as the message just saved says.
    Goal,
    /// Tell the model background commands it started have exited: the
    /// turn's first step does.
    Wake,
    /// Compact the history (`session/compact/start`).
    Compact,
    /// Review `target` (`review/start`), the reviewer starting from
    /// `reviewer`.
    Review {
        target: koda_protocol::review::ReviewTarget,
        reviewer: Box<KodaConfig>,
    },
}

/// `config` on `model` (an id or an alias): resolved with the live model
/// list, its window and capabilities asked of the provider. With the alias
/// it was named by, if one.
async fn on_model(
    config: &KodaConfig,
    model: &str,
) -> Result<(KodaConfig, Option<String>), ErrorObject> {
    let mut next = config.clone();
    let (id, by) = crate::settings::resolve_update(&next, model).await?;
    next.model = id.clone();
    next.model_settings.model = id;
    next.recalculate_model_derived();
    let probe = koda_core::providers::create_provider(&next.provider_settings());
    next.query_and_apply_capabilities(probe.as_ref()).await;
    Ok((next, by.map(str::to_string)))
}

/// How often an idle session looks in on its running background commands.
const WATCH_EVERY: std::time::Duration = std::time::Duration::from_millis(500);

/// What the task does once a turn has ended.
enum Next {
    /// Wait for the client.
    Idle,
    /// Compact, as the client asked during the turn.
    Compact(oneshot::Sender<Answer>),
    /// End: told to stop, or the host is gone.
    Stop,
}

/// An open session's parts the host's requests reach: its notes, its
/// background processes and agents, its MCP servers.
#[derive(Clone)]
pub(crate) struct SessionHandles {
    /// The project the session works in, whose notes `session/memory/*`
    /// read and write.
    pub project_root: PathBuf,
    /// The agent the session runs: its background processes for
    /// `session/backgroundTerminals/*` and its sub-agents for `agent/list`.
    pub agent: Arc<koda_core::agent::KodaAgent>,
    /// The session's MCP servers, for `mcpServerStatus/list`.
    pub mcp: Option<SharedMcpManager>,
}

/// A stored session as the protocol describes it, without what an open one
/// runs with: its mode is the one it last ran in, which resuming it keeps.
pub(crate) fn describe(stored: &koda_state::session_store::SessionInfo) -> Session {
    Session {
        id: stored.id.clone(),
        name: stored.title.clone(),
        preview: stored.preview.clone().unwrap_or_default(),
        created_at: stored.created_unix,
        updated_at: stored.updated_unix,
        cwd: stored.project_root.clone(),
        // As stored: the choice as made, which may be an alias. An open
        // session says what it resolved to.
        model: stored.model.clone(),
        model_provider: stored.provider.clone(),
        context_window: None,
        mode: stored
            .mode
            .as_deref()
            .and_then(koda_core::trust::TrustMode::parse),
        tools: None,
        git_info: None,
        instruction_sources: None,
        status: None,
        settings: None,
        source: Some(source_kind(stored.source.as_deref())),
        originator: stored.originator.clone(),
        forked_from_id: stored.forked_from_id.clone(),
        parent_session_id: stored.parent_session_id.clone(),
        ephemeral: stored.ephemeral,
        turns: Vec::new(),
    }
}

/// A stored session's source, as the protocol names it.
fn source_kind(stored: Option<&str>) -> koda_protocol::session::SessionSourceKind {
    use koda_protocol::session::SessionSourceKind;
    use koda_state::session_store::source;
    match stored {
        Some(source::CLI) => SessionSourceKind::Cli,
        Some(source::EXEC) => SessionSourceKind::Exec,
        Some(source::APP_SERVER) => SessionSourceKind::AppServer,
        Some(source::SUB_AGENT) => SessionSourceKind::SubAgent,
        _ => SessionSourceKind::Unknown,
    }
}

/// Answer a client that asked to join the open session `session_id`: the
/// stored session with its turns, and over them the latest turn as it
/// stands, put on the session's message queue under `token`.
async fn join(
    sink: &HostSink,
    db: &Database,
    session_id: &str,
    token: u64,
) -> Result<(), ErrorObject> {
    use koda_state::session_store::SessionStore;
    // Earlier turns are complete in the store once it has caught up; the
    // latest comes from memory, so nothing depends on when this read lands.
    sink.flush_history().await;
    let stored = db
        .get_session(session_id)
        .await
        .map_err(|e| internal(format!("couldn't read the session: {e:#}")))?
        .ok_or_else(|| internal(format!("session {session_id} isn't stored")))?;
    let mut session = describe(&stored);
    session.turns = crate::history::turns(db, session_id, false)
        .await
        .map_err(|e| internal(format!("couldn't read the session's turns: {e:#}")))?;
    sink.joined(token, session);
    Ok(())
}

/// How long [`HostSink::cut_off`] waits for the cut-off turn to be stored.
const CUT_OFF_STORE: std::time::Duration = std::time::Duration::from_secs(2);

/// What kind of server request is open, to read the client's answer.
#[derive(Debug, Clone, Copy)]
enum RequestKind {
    Approval,
    Question,
    LoopCap,
    Elicitation,
}

struct SinkState {
    projector: EventProjector,
    /// The prompt of the turn about to start, with its client id, the
    /// paths it mentioned and the images sent with it.
    prompt: Option<Prompt>,
    /// Client ids of steering texts sent and not yet delivered, oldest
    /// first; `None` where the client gave none.
    steers: VecDeque<Option<String>>,
    kinds: HashMap<RequestId, RequestKind>,
    /// The turn's end, held until the turn has returned, so an error it
    /// returned with goes on `turn/completed`.
    pending_end: Option<EngineEvent>,
    /// A context window the server stated mid-turn.
    learned_window: Option<usize>,
    /// What the running turn did, for the session's goal.
    goal_turn: crate::goal::TurnActivity,
    /// The goal's budget, watched while the turn spends it.
    goal_budget: Option<crate::goal::BudgetWatch>,
    /// MCP servers' requests for input waiting on the client, each with
    /// where its answer goes.
    elicitations: HashMap<RequestId, oneshot::Sender<Answer>>,
    /// Sub-agents' approval requests waiting on the client, each with where
    /// its answer goes. Not withdrawn when a turn ends: a background agent
    /// outlives it.
    agent_approvals: HashMap<RequestId, oneshot::Sender<Answer>>,
    /// The latest turn as the clients have been told of it, for one that
    /// joins.
    live_turn: Option<crate::live_turn::LiveTurn>,
    /// What the session's turns run with, as last reported.
    settings: Option<koda_protocol::session::SessionSettings>,
    /// The plan and the turn's diff as last sent, for a client that joins.
    last_plan: Option<Outgoing>,
    last_diff: Option<Outgoing>,
    /// Whether a turn is running, by the clients' account of it.
    turn_running: bool,
    /// What the session was last said to be doing.
    status: koda_protocol::session::SessionStatus,
    /// The session's task was stopped where it stood and its turn's end
    /// said for it ([`HostSink::cut_off`]): nothing more goes out.
    cut: bool,
    /// The turn is going on after the engine ended it ([`HostSink::go_on`]):
    /// the engine's next `TurnStart` is the same turn, not a new one.
    going_on: bool,
    /// What the turn had used and how long it had run when it last went on,
    /// which the engine's next account of it leaves out.
    used_before: Option<(koda_core::engine::UsageTotals, u64)>,
    /// The turn's use and time as the engine last gave them, with
    /// `used_before` added.
    used: Option<(koda_core::engine::UsageTotals, u64)>,
}

/// A turn's prompt, waiting for the turn to start: its text, the client's
/// ids for it, the paths it mentioned and the images sent with it.
type Prompt = (Vec<UserInput>, Vec<String>);

/// The session's [`EngineSink`]: engine events become protocol messages on
/// the client's queue.
pub(crate) struct HostSink {
    session_id: String,
    events: mpsc::UnboundedSender<Outgoing>,
    open_requests: OpenRequests,
    statuses: Statuses,
    /// Where the session's turns are stored as they are sent, for resuming
    /// it. `None` in tests that need no database.
    history: Option<crate::history::HistoryWriter>,
    /// Set under [`ApprovalPolicy::Never`]: where Koda's own answers go.
    answers: Option<mpsc::Sender<EngineCommand>>,
    /// Where Koda's notices to the running turn go.
    notices: mpsc::Sender<EngineCommand>,
    state: Mutex<SinkState>,
}

impl HostSink {
    fn lock(&self) -> std::sync::MutexGuard<'_, SinkState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn begin_turn(&self, prompt: Vec<UserInput>, client_user_message_ids: Vec<String>) {
        let mut state = self.lock();
        state.prompt = Some((prompt, client_user_message_ids));
        state.steers.clear();
    }

    /// A turn is starting: count what it does afresh, and watch `budget`.
    fn begin_goal_turn(&self, budget: Option<crate::goal::BudgetWatch>) {
        let mut state = self.lock();
        state.goal_turn = crate::goal::TurnActivity::default();
        state.goal_budget = budget;
    }

    /// What the turn that ended did.
    fn take_goal_turn(&self) -> crate::goal::TurnActivity {
        let mut state = self.lock();
        state.goal_budget = None;
        std::mem::take(&mut state.goal_turn)
    }

    /// Send `session/goal/updated`.
    fn goal_updated(&self, turn_id: Option<String>, goal: &koda_core::goal::Goal) {
        self.notify(ServerNotification::SessionGoalUpdated(
            koda_protocol::goal::SessionGoalUpdatedNotification {
                session_id: self.session_id.clone(),
                turn_id,
                goal: crate::goal::to_wire(goal),
            },
        ));
    }

    /// The session's task failed (`message` says how): end its running
    /// turn as failed and withdraw what it asked, so its clients aren't
    /// left waiting on a session that is gone.
    pub(crate) fn crashed(&self, message: &str) {
        let mut state = self.lock();
        let mut out = state.projector.resolve_all();
        let running = state
            .live_turn
            .as_ref()
            .map(|live| live.turn())
            .filter(|turn| turn.status == TurnStatus::InProgress);
        if let Some(turn) = running {
            out.extend(state.projector.project(
                None,
                EngineEvent::TurnEnd {
                    turn_id: turn.id,
                    reason: koda_core::engine::TurnEndReason::Error {
                        message: format!("Koda's session stopped on an internal error: {message}"),
                    },
                },
            ));
        }
        self.send(&mut state, out);
    }

    /// The session's task didn't stop in time and is being stopped where it
    /// stands: say the end of the turn it was running, as the task would
    /// have. Its open requests are resolved, then `turn/completed` says it
    /// was interrupted, and the turn is stored so. Codex does the same for
    /// a task that outlives its grace: it aborts the task and still sends
    /// `TurnAborted`. Nothing the task sends after this goes out, so the
    /// turn ends once.
    pub(crate) async fn cut_off(&self, why: &str) {
        let out = {
            let mut state = self.lock();
            if state.cut {
                return;
            }
            state.cut = true;
            state.prompt = None;
            state.steers.clear();
            let mut out = state.projector.resolve_all();
            let state = &mut *state;
            let waiting: Vec<RequestId> = state
                .elicitations
                .drain()
                .chain(state.agent_approvals.drain())
                .map(|(id, _)| id)
                .collect();
            for id in waiting {
                state.kinds.remove(&id);
                out.push(self.resolved_notice(&id));
            }
            let running = state
                .live_turn
                .as_ref()
                .map(|live| live.turn())
                .filter(|turn| turn.status == TurnStatus::InProgress);
            if let Some(turn) = running {
                // The end the turn reached but hadn't said, if it had one.
                let end = state.pending_end.take().unwrap_or(EngineEvent::TurnEnd {
                    turn_id: turn.id,
                    reason: koda_core::engine::TurnEndReason::Cancelled,
                });
                out.extend(state.projector.project(None, end));
                for message in &mut out {
                    if let Outgoing::Notification(ServerNotification::TurnCompleted(done)) = message
                        && done.turn.error.is_none()
                    {
                        done.turn.error = Some(TurnError {
                            message: why.to_string(),
                            code: None,
                        });
                    }
                }
            }
            out
        };
        if let Some(history) = &self.history {
            history.record(&out);
            // A turn stored without its end reads as interrupted too, so
            // a store that is slow doesn't hold the session's close.
            let _ = tokio::time::timeout(CUT_OFF_STORE, history.flush()).await;
        }
        let mut state = self.lock();
        self.publish_now(&mut state, out);
    }

    /// Wait until the turns sent so far are stored.
    async fn flush_history(&self) {
        if let Some(history) = &self.history {
            history.flush().await;
        }
    }

    /// The session's context for `session/context/read`
    /// ([`crate::events::EventProjector::context`]).
    fn context(
        &self,
        measured: Option<koda_protocol::context::ContextBreakdown>,
    ) -> Option<koda_protocol::context::ContextBreakdown> {
        self.lock().projector.context(measured)
    }

    /// The session's latest turn as its clients have been told of it.
    fn live_turn(&self) -> Option<crate::live_turn::LiveTurn> {
        self.lock().live_turn.clone()
    }

    /// Drop the latest turn and its diff, which a rewind has taken out.
    fn forget_latest_turn(&self) {
        let mut state = self.lock();
        state.live_turn = None;
        state.last_diff = None;
    }

    /// The window the server stated during the turn, if it did.
    fn take_learned_window(&self) -> Option<usize> {
        self.lock().learned_window.take()
    }

    /// Send a notification of the session's own, in order with its events.
    fn notify(&self, notification: ServerNotification) {
        let mut state = self.lock();
        self.send(&mut state, vec![Outgoing::Notification(notification)]);
    }

    fn queue_steer(&self, client_user_message_id: Option<String>) {
        self.lock().steers.push_back(client_user_message_id);
    }

    /// The engine ended the turn as completed and the session has steering
    /// text it accepted and the engine never took: the turn goes on with
    /// it. Its end is dropped unsaid, and the engine's next `TurnStart` and
    /// account of its use belong to the same turn. `false`, changing
    /// nothing, for a turn that ended any other way.
    fn go_on(&self) -> bool {
        let mut state = self.lock();
        let completed = matches!(
            state.pending_end,
            Some(EngineEvent::TurnEnd {
                reason: koda_core::engine::TurnEndReason::Complete,
                ..
            })
        );
        if !completed || state.cut {
            return false;
        }
        state.pending_end = None;
        state.going_on = true;
        state.used_before = state.used.take();
        true
    }

    /// The turn has returned: send its `turn/completed`, with `error` on it
    /// when the turn returned one and its end didn't already say why.
    /// Send `turn/completed`, once the turn is stored: a client that reads
    /// the session when the turn ends gets all of it.
    async fn end_turn(&self, error: Option<String>) {
        let out = {
            let mut state = self.lock();
            if state.cut {
                return;
            }
            state.prompt = None;
            state.steers.clear();
            let Some(end) = state.pending_end.take() else {
                return;
            };
            // Requests still open when the turn ends need no answer. An
            // MCP server still waiting for input is told it was cancelled.
            let mut out = state.projector.resolve_all();
            let waiting: Vec<RequestId> = state.elicitations.drain().map(|(id, _)| id).collect();
            for id in waiting {
                state.kinds.remove(&id);
                out.push(self.resolved_notice(&id));
            }
            out.extend(state.projector.project(None, end));
            if let Some(message) = error {
                for message_out in &mut out {
                    if let Outgoing::Notification(ServerNotification::TurnCompleted(done)) =
                        message_out
                        && done.turn.error.is_none()
                    {
                        done.turn.error = Some(TurnError {
                            message: message.clone(),
                            code: None,
                        });
                    }
                }
            }
            out
        };
        if let Some(history) = &self.history {
            history.record(&out);
            history.flush().await;
        }
        let mut state = self.lock();
        self.publish(&mut state, out);
    }

    /// The engine command the client's answer to `id` stands for, once
    /// `serverRequest/resolved` is out. `None` for a request that isn't
    /// open, such as one whose turn has ended.
    fn answer(&self, id: &RequestId, result: Answer) -> Option<EngineCommand> {
        let mut state = self.lock();
        let own = state.elicitations.remove(id);
        let own = own.or_else(|| state.agent_approvals.remove(id));
        if let Some(reply) = own {
            state.kinds.remove(id);
            let resolved = self.resolved_notice(id);
            self.send(&mut state, vec![resolved]);
            let _ = reply.send(result);
            return None;
        }
        let kind = state.kinds.remove(id)?;
        let engine_id = state.projector.engine_request(id)?;
        let command = engine_command(kind, engine_id.clone(), result);
        if let Some(resolved) = state.projector.resolved(&engine_id) {
            self.send(&mut state, vec![resolved]);
        }
        Some(command)
    }

    fn handle(&self, parent: Option<&str>, mut event: EngineEvent) {
        let mut state = self.lock();
        // The engine counts from its own start. A turn that went on
        // ([`Self::go_on`]) has what it used before that added.
        if parent.is_none()
            && let EngineEvent::TurnSummary {
                usage, elapsed_ms, ..
            } = &mut event
        {
            if let Some((used, took)) = &state.used_before {
                usage.add(used);
                *elapsed_ms += took;
            }
            state.used = Some((usage.clone(), *elapsed_ms));
        }
        let own_answer = self.answers.as_ref().and_then(|_| policy_answer(&event));
        if parent.is_none() {
            state.goal_turn.observe(&event);
        }
        // Every call, sub-agents' too, spends the goal's budget; reaching
        // it, the turn is told to wrap up.
        if let EngineEvent::ModelUsage { usage } = &event
            && let Some(text) = state
                .goal_budget
                .as_mut()
                .and_then(|watch| watch.charge(usage))
            && self
                .notices
                .try_send(EngineCommand::Notice { text })
                .is_err()
        {
            tracing::warn!("the turn's input is full; the goal's budget notice was lost");
        }
        let out = match (parent, event) {
            (None, EngineEvent::SteerDelivered { texts }) => {
                let ids = (0..texts.len())
                    .filter_map(|_| state.steers.pop_front().flatten())
                    .collect();
                state
                    .projector
                    .user_message(vec![UserInput::text(texts.join("\n\n"))], ids)
            }
            // The same turn going on: its clients have seen it start.
            (None, EngineEvent::TurnStart { .. }) if std::mem::take(&mut state.going_on) => {
                Vec::new()
            }
            (None, event @ EngineEvent::TurnStart { .. }) => {
                state.used_before = None;
                state.used = None;
                let mut out = state.projector.project(None, event);
                if let Some((content, ids)) = state.prompt.take() {
                    out.extend(state.projector.user_message(content, ids));
                }
                out
            }
            // Sent once the turn has returned ([`Self::end_turn`]).
            (None, event @ EngineEvent::ContextWindowChanged { tokens }) => {
                state.learned_window = Some(tokens);
                state.projector.project(None, event)
            }
            (None, event @ EngineEvent::TurnEnd { .. }) => {
                state.pending_end = Some(event);
                Vec::new()
            }
            (parent, event) => state.projector.project(parent, event),
        };
        self.send(&mut state, out);
        // Nobody is there to ask: answer at once and say so, as a server
        // does when another client answers.
        if let (Some((engine_id, command)), Some(answers)) = (own_answer, &self.answers) {
            if answers.try_send(command).is_err() {
                tracing::warn!("the turn's input is full; Koda's own answer was lost");
            }
            if let Some(resolved) = state.projector.resolved(&engine_id) {
                self.send(&mut state, vec![resolved]);
            }
        }
    }

    /// Store what `out` adds to the session's turns, and put it on the
    /// client's queue. Called with the lock held, so messages keep their
    /// order.
    fn send(&self, state: &mut SinkState, out: Vec<Outgoing>) {
        if state.cut {
            return;
        }
        if let Some(history) = &self.history {
            history.record(&out);
        }
        self.publish(state, out);
    }

    /// Take note of what `out` says the session's turn, settings, plan and
    /// diff now are, for a client that joins later, and put it on the
    /// client's queue. For messages already stored.
    fn publish(&self, state: &mut SinkState, out: Vec<Outgoing>) {
        if state.cut {
            return;
        }
        self.publish_now(state, out);
    }

    /// [`Self::publish`], for the one sender a cut-off session still has:
    /// the cut-off itself.
    fn publish_now(&self, state: &mut SinkState, out: Vec<Outgoing>) {
        for message in &out {
            crate::live_turn::LiveTurn::observe(&mut state.live_turn, message);
            match message {
                Outgoing::Notification(ServerNotification::SessionSettingsUpdated(updated)) => {
                    state.settings = Some(updated.session_settings.clone());
                }
                Outgoing::Notification(ServerNotification::TurnPlanUpdated(_)) => {
                    state.last_plan = Some(message.clone());
                }
                Outgoing::Notification(ServerNotification::TurnDiffUpdated(_)) => {
                    state.last_diff = Some(message.clone());
                }
                // A new turn has changed nothing yet.
                Outgoing::Notification(ServerNotification::TurnStarted(_)) => {
                    state.last_diff = None;
                }
                _ => {}
            }
        }
        self.deliver(state, out);
    }

    /// What the session's turns run with from the start.
    fn set_settings(&self, settings: koda_protocol::session::SessionSettings) {
        self.lock().settings = Some(settings);
    }

    /// Answer a join: put `session`, with its latest turn as it stands, on
    /// the message queue under `token`. With the lock held, so it sits
    /// between the messages it accounts for and the ones that follow.
    fn joined(&self, token: u64, mut session: koda_protocol::session::Session) {
        let state = self.lock();
        if state.cut {
            return;
        }
        if let Some(live) = &state.live_turn {
            live.over(&mut session.turns);
        }
        session.status = Some(state.status.clone());
        session.settings = state.settings.clone().map(Box::new);
        // What the joiner wasn't there to hear: the token counts on the
        // latest turn, then the plan and that turn's diff as last sent.
        let mut replay = Vec::new();
        if let Some(turn) = session.turns.last() {
            replay.push(Outgoing::Notification(
                ServerNotification::SessionTokenUsageUpdated(
                    koda_protocol::session::SessionTokenUsageUpdatedNotification {
                        session_id: self.session_id.clone(),
                        turn_id: turn.id.clone(),
                        token_usage: state.projector.token_usage().clone(),
                    },
                ),
            ));
        }
        replay.extend(state.last_plan.clone());
        replay.extend(state.last_diff.clone());
        let _ = self.events.send(Outgoing::Joined {
            token,
            session: Box::new(session),
            replay,
        });
    }

    /// Put `out` on the client's queue, keeping the open-request tables in
    /// step.
    fn deliver(&self, state: &mut SinkState, out: Vec<Outgoing>) {
        for message in out {
            match &message {
                Outgoing::Request(request) => {
                    let kind = match request {
                        ServerRequest::ToolCallApproval { .. } => RequestKind::Approval,
                        ServerRequest::UserInput { .. } => RequestKind::Question,
                        ServerRequest::LoopCap { .. } => RequestKind::LoopCap,
                        ServerRequest::McpServerElicitation { .. } => RequestKind::Elicitation,
                    };
                    state.kinds.insert(request.id().clone(), kind);
                    self.open_requests
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(request.id().clone(), self.session_id.clone());
                }
                Outgoing::Notification(ServerNotification::ServerRequestResolved(resolved)) => {
                    state.kinds.remove(&resolved.request_id);
                    self.open_requests
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(&resolved.request_id);
                }
                Outgoing::Notification(_) | Outgoing::Joined { .. } => {}
            }
            match &message {
                Outgoing::Notification(ServerNotification::TurnStarted(_)) => {
                    state.turn_running = true;
                }
                Outgoing::Notification(ServerNotification::TurnCompleted(_)) => {
                    state.turn_running = false;
                }
                _ => {}
            }
            // A client that has gone just stops reading.
            let _ = self.events.send(message);
        }
        self.say_status(state);
    }

    /// What the session is doing now: a turn running, or an answer waited
    /// on (a background agent may ask with no turn running).
    fn status(state: &SinkState) -> koda_protocol::session::SessionStatus {
        use koda_protocol::session::{SessionActiveFlag, SessionStatus};
        let waits = |on: fn(&RequestKind) -> bool| state.kinds.values().any(on);
        let mut active_flags = Vec::new();
        if waits(|kind| !matches!(kind, RequestKind::Question)) {
            active_flags.push(SessionActiveFlag::WaitingOnApproval);
        }
        if waits(|kind| matches!(kind, RequestKind::Question)) {
            active_flags.push(SessionActiveFlag::WaitingOnUserInput);
        }
        if state.turn_running || !active_flags.is_empty() {
            SessionStatus::Active { active_flags }
        } else {
            SessionStatus::Idle
        }
    }

    /// Send `session/status/changed` if what the session is doing changed,
    /// after the messages that changed it, as Codex sends a thread's.
    fn say_status(&self, state: &mut SinkState) {
        let status = Self::status(state);
        if status == state.status {
            return;
        }
        state.status = status.clone();
        self.statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(self.session_id.clone(), status.clone());
        let _ = self.events.send(Outgoing::Notification(
            ServerNotification::SessionStatusChanged(
                koda_protocol::session::SessionStatusChangedNotification {
                    session_id: self.session_id.clone(),
                    status,
                },
            ),
        ));
    }
}

impl HostSink {
    /// `serverRequest/resolved` for one of the host's own requests.
    fn resolved_notice(&self, id: &RequestId) -> Outgoing {
        Outgoing::Notification(ServerNotification::ServerRequestResolved(
            koda_protocol::server::ServerRequestResolvedNotification {
                session_id: self.session_id.clone(),
                request_id: id.clone(),
            },
        ))
    }

    /// Ask the client for an MCP server's request for input. `None` when
    /// nobody is there to ask (`koda exec`), which declines it.
    fn elicit(
        &self,
        request: koda_core::mcp::elicitation::ElicitationRequest,
    ) -> Option<oneshot::Receiver<Answer>> {
        if self.answers.is_some() {
            return None;
        }
        let (reply, answer) = oneshot::channel();
        let mut state = self.lock();
        let id = state.projector.new_request_id();
        state.elicitations.insert(id.clone(), reply);
        let params = koda_protocol::mcp::McpServerElicitationRequestParams {
            session_id: self.session_id.clone(),
            server_name: request.server,
            message: request.message,
            requested_schema: request.requested_schema,
            url: request.url,
        };
        self.send(
            &mut state,
            vec![Outgoing::Request(ServerRequest::McpServerElicitation {
                id,
                params,
            })],
        );
        Some(answer)
    }
}

impl HostSink {
    /// Ask the client to approve a sub-agent's call: the decision itself when
    /// Koda answers its own requests ([`ApprovalPolicy::Never`]), otherwise
    /// the request's id and where its answer arrives.
    fn ask_for_agent(
        &self,
        request: koda_core::approval_flow::AgentApproval,
    ) -> Result<ApprovalDecision, (RequestId, oneshot::Receiver<Answer>)> {
        if self.answers.is_some() {
            // The call's item says what was refused, as the main agent's
            // does when its request is answered.
            self.lock().projector.note_detail(
                &request.tool_call_id,
                request.detail.clone(),
                request.preview.as_ref(),
            );
            let event = EngineEvent::ApprovalRequest {
                id: String::new(),
                tool_call_id: request.tool_call_id,
                tool_name: request.tool_name,
                detail: request.detail,
                // The policy reads whether it asks to leave the sandbox.
                command: request.command,
                preview: None,
                effect: request.effect,
                allow_for_session: false,
                grant_root: None,
            };
            return Ok(match policy_answer(&event) {
                Some((_, EngineCommand::ApprovalResponse { decision, .. })) => decision,
                _ => ApprovalDecision::Reject,
            });
        }
        let (reply, answer) = oneshot::channel();
        let mut state = self.lock();
        let (id, params) = state.projector.agent_approval(request);
        state.agent_approvals.insert(id.clone(), reply);
        self.send(
            &mut state,
            vec![Outgoing::Request(ServerRequest::ToolCallApproval {
                id: id.clone(),
                params,
            })],
        );
        Err((id, answer))
    }

    /// Ask the client whether a command may reach a host off the proxy's
    /// allow-list: refused at once when Koda answers its own requests, as
    /// a headless run can't ask anyone, and for a connection no command
    /// owns while no turn runs.
    fn ask_for_network(
        &self,
        request: koda_core::network_approval::NetworkApproval,
    ) -> Result<ApprovalDecision, (RequestId, oneshot::Receiver<Answer>)> {
        if self.answers.is_some() {
            return Ok(ApprovalDecision::RejectAuto {
                reason: "no one to ask about the host".into(),
            });
        }
        let mut state = self.lock();
        // A connection no command can own is asked about only during a
        // turn, as Codex refuses one with no active turn.
        if request.tool_call_id.is_none() && !state.turn_running {
            return Ok(ApprovalDecision::Reject);
        }
        let (reply, answer) = oneshot::channel();
        let (id, params) = state.projector.network_approval(request);
        state.agent_approvals.insert(id.clone(), reply);
        self.send(
            &mut state,
            vec![Outgoing::Request(ServerRequest::ToolCallApproval {
                id: id.clone(),
                params,
            })],
        );
        Err((id, answer))
    }

    /// Withdraw a sub-agent's request that is no longer waited on: the agent
    /// was stopped.
    fn withdraw(&self, id: &RequestId) {
        let mut state = self.lock();
        if state.agent_approvals.remove(id).is_some() {
            state.kinds.remove(id);
            let resolved = self.resolved_notice(id);
            self.send(&mut state, vec![resolved]);
        }
    }
}

/// Sub-agents' approvals, asked of the session's client through the sink, as
/// Claude Code and Codex ask for a sub-agent in the main session.
struct HostApprover {
    sink: std::sync::Weak<HostSink>,
}

/// Withdraws a request when its sub-agent stops waiting for it.
struct Asked {
    sink: Arc<HostSink>,
    id: Option<RequestId>,
}

impl Drop for Asked {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.sink.withdraw(&id);
        }
    }
}

#[async_trait::async_trait]
impl koda_core::approval_flow::Approver for HostApprover {
    async fn approve(
        &self,
        request: koda_core::approval_flow::AgentApproval,
    ) -> Option<ApprovalDecision> {
        let sink = self.sink.upgrade()?;
        let asked = sink.ask_for_agent(request);
        wait_for(sink, asked).await
    }

    async fn approve_network(
        &self,
        request: koda_core::network_approval::NetworkApproval,
    ) -> Option<ApprovalDecision> {
        let sink = self.sink.upgrade()?;
        let asked = sink.ask_for_network(request);
        wait_for(sink, asked).await
    }
}

/// The answer to a request [`HostSink`] sent, or Koda's own answer; the
/// request is withdrawn if the waiter goes away first.
async fn wait_for(
    sink: Arc<HostSink>,
    asked: Result<ApprovalDecision, (RequestId, oneshot::Receiver<Answer>)>,
) -> Option<ApprovalDecision> {
    let (id, answer) = match asked {
        Ok(decision) => return Some(decision),
        Err(asked) => asked,
    };
    let mut asked = Asked {
        sink,
        id: Some(id.clone()),
    };
    let result = answer.await.ok()?;
    // Answered: nothing to withdraw.
    asked.id = None;
    match engine_command(RequestKind::Approval, String::new(), result) {
        EngineCommand::ApprovalResponse { decision, .. } => Some(decision),
        _ => None,
    }
}

/// The session's answer to its MCP servers' requests for input: the
/// client's, through the sink.
struct HostElicitor {
    sink: std::sync::Weak<HostSink>,
}

#[async_trait::async_trait]
impl koda_core::mcp::elicitation::Elicitor for HostElicitor {
    async fn elicit(
        &self,
        request: koda_core::mcp::elicitation::ElicitationRequest,
    ) -> koda_core::mcp::elicitation::ElicitationAnswer {
        use koda_core::mcp::elicitation::ElicitationAnswer;
        use koda_protocol::mcp::{McpServerElicitationAction, McpServerElicitationRequestResponse};
        let Some(answer) = self.sink.upgrade().and_then(|sink| sink.elicit(request)) else {
            return ElicitationAnswer::Decline;
        };
        // The turn ended, or the client refused or sent no answer we read.
        let Ok(Ok(value)) = answer.await else {
            return ElicitationAnswer::Cancel;
        };
        match serde_json::from_value::<McpServerElicitationRequestResponse>(value) {
            Ok(response) => match response.action {
                McpServerElicitationAction::Accept => ElicitationAnswer::Accept(response.content),
                McpServerElicitationAction::Decline => ElicitationAnswer::Decline,
                McpServerElicitationAction::Cancel => ElicitationAnswer::Cancel,
            },
            Err(e) => {
                tracing::warn!("an elicitation's answer didn't decode: {e}");
                ElicitationAnswer::Cancel
            }
        }
    }
}

impl EngineSink for HostSink {
    fn emit(&self, event: EngineEvent) {
        self.handle(None, event);
    }

    fn emit_child(&self, parent_id: &str, event: EngineEvent) {
        self.handle(Some(parent_id), event);
    }

    /// Whether a person can answer an approval: not when Koda answers its
    /// own, so a tool doesn't point the model at a way out it can't take.
    fn can_ask(&self) -> bool {
        self.answers.is_none()
    }
}

/// The engine command for the client's answer to a request of `kind`. An
/// error, or an answer that doesn't decode, counts as no: the approval is
/// refused, the question gets an empty answer, the loop stops. An approval
/// whose answer doesn't decode is refused as a failed request, not as the
/// user's no, as Codex answers it with `ReviewDecision::denied("approval
/// request failed")`, so the model and the client can tell them apart.
fn engine_command(kind: RequestKind, id: String, result: Answer) -> EngineCommand {
    fn decode<T: serde::de::DeserializeOwned>(result: Answer) -> Option<T> {
        match result {
            Ok(value) => serde_json::from_value::<T>(value)
                // An error, as Codex logs `failed to deserialize
                // ToolRequestUserInputResponse`: a client sent the wrong shape,
                // and the person's answer was lost.
                .inspect_err(|e| tracing::error!("a server request's answer didn't decode: {e}"))
                .ok(),
            Err(error) => {
                tracing::debug!("the client refused a server request: {error}");
                None
            }
        }
    }
    match kind {
        // Answered in `HostSink::answer`, never turned into a command.
        RequestKind::Elicitation => EngineCommand::Notice {
            text: String::new(),
        },
        RequestKind::Approval => EngineCommand::ApprovalResponse {
            id,
            decision: match result.map(serde_json::from_value::<ToolCallApprovalResponse>) {
                Ok(Ok(answer)) => match answer.decision {
                    item::ApprovalDecision::Accept => ApprovalDecision::Approve,
                    item::ApprovalDecision::AcceptForSession => ApprovalDecision::ApproveForSession,
                    item::ApprovalDecision::DeclineWithFeedback { feedback } => {
                        ApprovalDecision::RejectWithFeedback { feedback }
                    }
                    item::ApprovalDecision::Decline => ApprovalDecision::Reject,
                    item::ApprovalDecision::Cancel => ApprovalDecision::Cancel,
                },
                Ok(Err(error)) => {
                    tracing::error!("an approval's answer didn't decode: {error}");
                    ApprovalDecision::RejectAuto {
                        reason: format!(
                            "approval request failed: the client's answer didn't decode \
                             ({error})"
                        ),
                    }
                }
                Err(error) => {
                    tracing::debug!("the client refused an approval: {error}");
                    ApprovalDecision::Reject
                }
            },
        },
        RequestKind::Question => EngineCommand::AskUserResponse {
            id,
            answer: decode::<UserInputResponse>(result)
                .map(|r| r.answer)
                .unwrap_or_default(),
        },
        RequestKind::LoopCap => EngineCommand::LoopDecision {
            id,
            action: match decode::<LoopCapResponse>(result).map(|r| r.decision) {
                Some(LoopCapDecision::Continue50) => LoopContinuation::Continue50,
                Some(LoopCapDecision::Continue200) => LoopContinuation::Continue200,
                Some(LoopCapDecision::Stop) | None => LoopContinuation::Stop,
            },
        },
    }
}

/// Koda's own answer to a request when nobody is there to ask
/// ([`ApprovalPolicy::Never`]), with the engine's id for it: approve what the
/// mode let through to an approval, refuse destructive actions, anything
/// outside the sandbox, a page off WebFetch's documentation list, and any
/// command or edit on a machine with no sandbox; answer a question with nothing, go on at the loop cap.
fn policy_answer(event: &EngineEvent) -> Option<(String, EngineCommand)> {
    let command = match event {
        EngineEvent::ApprovalRequest {
            id,
            effect,
            tool_name,
            command,
            ..
        } => {
            let decision = if command.as_ref().is_some_and(|c| c.outside_sandbox) {
                ApprovalDecision::RejectAuto {
                    reason: format!(
                        "running '{tool_name}' outside the sandbox auto-rejected (headless \
                         mode has no human to approve it). Do without it, or tell the \
                         operator which command to run themselves."
                    ),
                }
            } else if *effect == koda_core::tools::ToolEffect::Destructive {
                // #1022 B15: `RejectAuto`, so the model can tell a structural
                // block from a person's no. With "User rejected this action."
                // it kept asking a user who wasn't there.
                ApprovalDecision::RejectAuto {
                    reason: format!(
                        "destructive action '{tool_name}' auto-rejected (headless mode \
                         refuses destructive ops by policy; no human is available to \
                         approve). Adapt your plan: avoid this kind of action for the \
                         rest of this session, or ask the operator to re-run \
                         interactively."
                    ),
                }
            } else if koda_core::mcp::is_mcp_tool_name(tool_name) {
                // An MCP tool asks only when it may reach anything, and
                // Codex's `exec` refuses what would ask.
                ApprovalDecision::RejectAuto {
                    reason: format!(
                        "MCP tool '{tool_name}' auto-rejected: its server doesn't mark it \
                         read-only or closed-world, so it needs a person's yes, and headless \
                         mode has none. Do without it, or tell the operator to run \
                         interactively."
                    ),
                }
            } else if tool_name == "WebFetch" {
                // A page off the documentation list asks: the URL can carry
                // what the model read to any host. The proxy refuses a host
                // off its list here, and WebFetch is refused the same way.
                ApprovalDecision::RejectAuto {
                    reason: "WebFetch auto-rejected: a page from a site off the documentation \
                             list needs a person's yes, and headless mode has none. Do \
                             without it, or tell the operator which page to read."
                        .to_string(),
                }
            } else if matches!(tool_name.as_str(), "Write" | "Edit") {
                // An edit asks only for what nobody should change unwatched:
                // Koda's settings, `.git`, agents and skills, the user's
                // notes vault, or every edit with no sandbox. Codex's
                // `exec` rejects what would ask.
                ApprovalDecision::RejectAuto {
                    reason: format!(
                        "'{tool_name}' auto-rejected: this edit needs a person's yes (Koda's \
                         settings, .git, agents or skills, the user's notes vault, or a \
                         machine with no kernel sandbox), and headless mode has none. Leave \
                         that file alone, or tell the operator what to change."
                    ),
                }
            } else if !koda_core::sandbox::is_available()
                && matches!(tool_name.as_str(), "Bash" | "Monitor")
            {
                // With no kernel sandbox, every command and edit asks, and
                // nobody here can answer: running them unsandboxed and
                // unwatched is what Auto used to refuse to start for.
                ApprovalDecision::RejectAuto {
                    reason: format!(
                        "'{tool_name}' auto-rejected: this machine has no kernel sandbox, \
                         so every change needs a person's yes, and headless mode has \
                         none. Read and report instead, or tell the operator to install \
                         the sandbox or run interactively."
                    ),
                }
            } else {
                ApprovalDecision::Approve
            };
            EngineCommand::ApprovalResponse {
                id: id.clone(),
                decision,
            }
        }
        EngineEvent::AskUserRequest { id, .. } => EngineCommand::AskUserResponse {
            id: id.clone(),
            answer: String::new(),
        },
        EngineEvent::LoopCapReached { id, .. } => EngineCommand::LoopDecision {
            id: id.clone(),
            action: LoopContinuation::Continue200,
        },
        _ => return None,
    };
    let id = match &command {
        EngineCommand::ApprovalResponse { id, .. }
        | EngineCommand::AskUserResponse { id, .. }
        | EngineCommand::LoopDecision { id, .. } => id.clone(),
        _ => unreachable!("only answers are built above"),
    };
    Some((id, command))
}

/// Answer a goal request, sending what changed to the session's clients.
/// The goal, when the request set it.
async fn goal_request(
    db: &Database,
    session_id: &str,
    sink: &HostSink,
    request: GoalRequest,
    reply: oneshot::Sender<Answer>,
    max_budget: Option<i64>,
) -> Option<crate::goal::GoalSet> {
    use koda_protocol::goal::{
        SessionGoalClearResponse, SessionGoalClearedNotification, SessionGoalGetResponse,
        SessionGoalSetResponse,
    };
    let read = |e: anyhow::Error| internal(format!("couldn't read the goal: {e:#}"));
    match request {
        GoalRequest::Get => {
            let answer = db
                .get_goal(session_id)
                .await
                .map_err(read)
                .and_then(|goal| {
                    to_json(SessionGoalGetResponse {
                        goal: goal.as_ref().map(crate::goal::to_wire),
                    })
                });
            let _ = reply.send(answer);
            None
        }
        GoalRequest::Clear => {
            match db.delete_goal(session_id).await {
                Ok(cleared) => {
                    let _ = reply.send(to_json(SessionGoalClearResponse {
                        cleared: cleared.is_some(),
                    }));
                    if cleared.is_some() {
                        sink.notify(ServerNotification::SessionGoalCleared(
                            SessionGoalClearedNotification {
                                session_id: session_id.to_string(),
                            },
                        ));
                    }
                }
                Err(e) => {
                    let _ = reply.send(Err(internal(format!("couldn't clear the goal: {e:#}"))));
                }
            }
            None
        }
        GoalRequest::Set(params) => {
            match crate::goal::set(db, session_id, params, max_budget).await {
                Ok(set) => {
                    let _ = reply.send(to_json(SessionGoalSetResponse {
                        goal: crate::goal::to_wire(&set.goal),
                    }));
                    sink.goal_updated(None, &set.goal);
                    Some(set)
                }
                Err(error) => {
                    let _ = reply.send(Err(error));
                    None
                }
            }
        }
    }
}

fn core_mode(mode: koda_protocol::state::TrustMode) -> koda_core::trust::TrustMode {
    use koda_core::trust::TrustMode as C;
    use koda_protocol::state::TrustMode as P;
    match mode {
        P::Plan => C::Plan,
        P::Auto => C::Auto,
    }
}

/// Take session `id`'s writer lock for this process. Another process
/// writing it is refused with Codex's wording and error code: "session {id}
/// already has an active writer", `-32600`.
pub(crate) async fn take_writer(
    db: &Database,
    id: &str,
) -> Result<koda_state::writer_lock::WriterLockGuard, ErrorObject> {
    db.acquire_writer(id).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::WouldBlock {
            invalid(e.to_string())
        } else {
            internal(format!("couldn't take the session's writer lock: {e}"))
        }
    })
}

pub(crate) fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_REQUEST, message)
}

pub(crate) fn internal(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INTERNAL_ERROR, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use koda_core::engine::TurnEndReason;
    use koda_core::tools::{OUTSIDE_SANDBOX_TAG, ToolEffect};

    fn sink(
        answers: Option<mpsc::Sender<EngineCommand>>,
    ) -> (HostSink, mpsc::UnboundedReceiver<Outgoing>) {
        let (events, rx) = mpsc::unbounded_channel();
        let sink = HostSink {
            session_id: "s1".to_string(),
            events,
            open_requests: OpenRequests::default(),
            statuses: Statuses::default(),
            history: None,
            answers,
            notices: mpsc::channel(8).0,
            state: Mutex::new(SinkState {
                projector: EventProjector::with_request_ids("s1", Arc::default()),
                prompt: None,
                steers: VecDeque::new(),
                kinds: HashMap::new(),
                pending_end: None,
                learned_window: None,
                goal_turn: crate::goal::TurnActivity::default(),
                goal_budget: None,
                elicitations: HashMap::new(),
                agent_approvals: HashMap::new(),
                live_turn: None,
                settings: None,
                last_plan: None,
                last_diff: None,
                turn_running: false,
                status: koda_protocol::session::SessionStatus::Idle,
                cut: false,
                going_on: false,
                used_before: None,
                used: None,
            }),
        };
        (sink, rx)
    }

    fn approval(id: &str, effect: ToolEffect, detail: &str) -> EngineEvent {
        EngineEvent::ApprovalRequest {
            id: id.into(),
            tool_call_id: format!("call-{id}"),
            tool_name: "Bash".into(),
            detail: detail.into(),
            command: None,
            preview: None,
            effect,
            allow_for_session: false,
            grant_root: None,
        }
    }

    /// What the sink sent, without `session/status/changed`, which the
    /// socket tests follow.
    fn drain(rx: &mut mpsc::UnboundedReceiver<Outgoing>) -> Vec<Outgoing> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|message| {
                !matches!(
                    message,
                    Outgoing::Notification(ServerNotification::SessionStatusChanged(_))
                )
            })
            .collect()
    }

    fn agent_request(
        id: Option<&str>,
        effect: ToolEffect,
    ) -> koda_core::approval_flow::AgentApproval {
        koda_core::approval_flow::AgentApproval {
            agent_name: "task".into(),
            agent_id: id.map(str::to_string),
            tool_call_id: "sub-call".into(),
            tool_name: "Write".into(),
            detail: "write a.txt".into(),
            command: None,
            preview: None,
            effect,
            allow_for_session: true,
            grant_root: None,
        }
    }

    /// A sub-agent's request names it, and its answer goes to it alone,
    /// not to the turn: it survives the turn's end.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_sub_agents_request_names_it_and_gets_its_answer() {
        use koda_core::approval_flow::Approver;
        let (sink, mut events) = sink(None);
        let sink = Arc::new(sink);
        let approver = HostApprover {
            sink: Arc::downgrade(&sink),
        };
        let asked = tokio::spawn(async move {
            approver
                .approve(agent_request(Some("a1b2"), ToolEffect::LocalMutation))
                .await
        });
        let request = loop {
            if let Some(Outgoing::Request(ServerRequest::ToolCallApproval { id, params })) =
                drain(&mut events).into_iter().next()
            {
                break (id, params);
            }
            tokio::task::yield_now().await;
        };
        let (id, params) = request;
        let agent = params.agent.expect("names the agent");
        assert_eq!(agent.name, "task");
        assert_eq!(agent.id.as_deref(), Some("a1b2"));
        assert_eq!(params.item_id, "sub-call");
        // A turn ending doesn't withdraw it.
        sink.lock().pending_end = None;
        sink.end_turn(None).await;
        let answer = serde_json::json!({"decision": "acceptForSession"});
        assert!(
            sink.answer(&id, Ok(answer)).is_none(),
            "nothing goes to the turn"
        );
        assert_eq!(
            asked.await.unwrap(),
            Some(ApprovalDecision::ApproveForSession)
        );
        assert!(
            drain(&mut events).iter().any(|m| matches!(
                m,
                Outgoing::Notification(ServerNotification::ServerRequestResolved(r))
                    if r.request_id == id
            )),
            "the request is resolved for every client"
        );
    }

    /// A sub-agent stopped while it waits withdraws its request.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stopped_sub_agent_withdraws_its_request() {
        use koda_core::approval_flow::Approver;
        let (sink, mut events) = sink(None);
        let sink = Arc::new(sink);
        let approver = HostApprover {
            sink: Arc::downgrade(&sink),
        };
        let asking = tokio::spawn(async move {
            approver
                .approve(agent_request(None, ToolEffect::LocalMutation))
                .await
        });
        let id = loop {
            if let Some(Outgoing::Request(request)) = drain(&mut events).into_iter().next() {
                break request.id().clone();
            }
            tokio::task::yield_now().await;
        };
        asking.abort();
        let _ = asking.await;
        let resolved = drain(&mut events);
        assert!(
            resolved.iter().any(|m| matches!(
                m,
                Outgoing::Notification(ServerNotification::ServerRequestResolved(r))
                    if r.request_id == id
            )),
            "{resolved:?}"
        );
        assert!(sink.lock().agent_approvals.is_empty());
    }

    /// A host no running command reached for is asked about only during a
    /// turn, as Codex refuses one with no active turn; with a turn running
    /// the question goes to the client, naming no command.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unowned_host_is_asked_about_only_during_a_turn() {
        use koda_core::approval_flow::Approver;
        let request = || koda_core::network_approval::NetworkApproval {
            tool_call_id: None,
            command: None,
            host: "example.com".into(),
            port: 443,
            protocol: koda_sandbox::NetworkProtocol::Https,
        };
        let (sink, mut events) = sink(None);
        let sink = Arc::new(sink);
        let approver = HostApprover {
            sink: Arc::downgrade(&sink),
        };
        assert_eq!(
            approver.approve_network(request()).await,
            Some(ApprovalDecision::Reject)
        );
        assert!(drain(&mut events).is_empty(), "nothing asked while idle");

        sink.emit(EngineEvent::TurnStart {
            turn_id: "t1".into(),
        });
        let asking = tokio::spawn(async move { approver.approve_network(request()).await });
        let asked = loop {
            let message = events.recv().await.unwrap();
            if let Outgoing::Request(ServerRequest::ToolCallApproval { params, .. }) = message {
                break params;
            }
        };
        assert_eq!(asked.item_id, "");
        assert_eq!(
            asked.command.as_deref(),
            Some("network-access example.com:443")
        );
        assert_eq!(
            asked.network_approval_context.map(|n| n.host).as_deref(),
            Some("example.com")
        );
        asking.abort();
    }

    /// With nobody to ask (`koda exec`), Koda answers a sub-agent as it does
    /// the main agent: commands go ahead where the sandbox holds them, and
    /// are refused on a machine with none; an edit that asks (Koda's
    /// settings, `.git`), a page off WebFetch's documentation list and
    /// destructive actions are refused.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_nobody_to_ask_a_sub_agent_gets_the_policy_answer() {
        use koda_core::approval_flow::Approver;
        let (sink, mut events) = sink(Some(mpsc::channel(8).0));
        let sink = Arc::new(sink);
        let approver = HostApprover {
            sink: Arc::downgrade(&sink),
        };
        let mut command = agent_request(None, ToolEffect::LocalMutation);
        command.tool_name = "Bash".into();
        let command = approver.approve(command).await;
        if koda_core::sandbox::is_available() {
            assert_eq!(command, Some(ApprovalDecision::Approve));
        } else {
            assert!(
                matches!(&command, Some(ApprovalDecision::RejectAuto { reason })
                    if reason.contains("no kernel sandbox")),
                "{command:?}"
            );
        }
        let write = approver
            .approve(agent_request(None, ToolEffect::LocalMutation))
            .await;
        assert!(
            matches!(&write, Some(ApprovalDecision::RejectAuto { reason })
                if reason.contains("needs a person's yes")),
            "{write:?}"
        );
        let mut mcp = agent_request(None, ToolEffect::RemoteAction);
        mcp.tool_name = "tracker__close".into();
        let mcp = approver.approve(mcp).await;
        assert!(
            matches!(&mcp, Some(ApprovalDecision::RejectAuto { reason })
                if reason.contains("MCP tool")),
            "{mcp:?}"
        );
        let mut fetch = agent_request(None, ToolEffect::RemoteAction);
        fetch.tool_name = "WebFetch".into();
        let fetch = approver.approve(fetch).await;
        assert!(
            matches!(&fetch, Some(ApprovalDecision::RejectAuto { reason })
                if reason.contains("WebFetch")),
            "{fetch:?}"
        );
        assert!(matches!(
            approver
                .approve(agent_request(None, ToolEffect::Destructive))
                .await,
            Some(ApprovalDecision::RejectAuto { .. })
        ));
        assert!(drain(&mut events).is_empty(), "nothing asked of a client");
    }

    /// A sub-agent's call refused that way says what was refused, as the
    /// main agent's does, and one that asks to leave the sandbox is refused
    /// as that.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_sub_agents_refused_call_says_what_was_refused() {
        use koda_core::approval_flow::Approver;
        let (sink, mut events) = sink(Some(mpsc::channel(8).0));
        let sink = Arc::new(sink);
        sink.emit(EngineEvent::TurnStart {
            turn_id: "t1".into(),
        });
        sink.emit_child(
            "agent",
            EngineEvent::ToolCallStart {
                id: "sub-call".into(),
                name: "Bash".into(),
                args: serde_json::json!({"command": "git push", "outside_sandbox": true}),
                is_sub_agent: true,
                preview: None,
            },
        );
        let approver = HostApprover {
            sink: Arc::downgrade(&sink),
        };
        let mut request = agent_request(None, ToolEffect::Destructive);
        request.tool_name = "Bash".into();
        request.detail = "git push".into();
        request.command = koda_core::tools::approval_command(
            "Bash",
            &serde_json::json!({"command": "git push", "outside_sandbox": true}),
            std::path::Path::new("/work"),
        );
        let decision = approver.approve(request).await;
        assert!(
            matches!(&decision, Some(ApprovalDecision::RejectAuto { reason })
                if reason.contains("outside the sandbox")),
            "{decision:?}"
        );
        sink.emit_child(
            "agent",
            EngineEvent::ToolCallResult {
                id: "sub-call".into(),
                name: "Bash".into(),
                output: "[auto-rejected]".into(),
                outcome: koda_core::engine::event::ToolOutcome::Declined,
                exit_code: None,
                duration_ms: None,
            },
        );
        let completed = drain(&mut events)
            .into_iter()
            .find_map(|message| match message {
                Outgoing::Notification(ServerNotification::ItemCompleted(n)) => Some(n.item),
                _ => None,
            })
            .expect("the call completed");
        let koda_protocol::item::Item::ToolCall { detail, .. } = completed else {
            panic!("{completed:?}");
        };
        assert_eq!(detail.as_deref(), Some("git push"));
    }

    /// What `koda exec` has always answered, now answered by the host.
    #[test]
    fn with_nobody_to_ask_koda_answers_by_its_policy() {
        let (tx, mut commands) = mpsc::channel(8);
        let (sink, mut events) = sink(Some(tx));
        assert!(!sink.can_ask(), "nobody can approve a way out");

        sink.emit(approval("a1", ToolEffect::LocalMutation, "write a.txt"));
        sink.emit(approval("a2", ToolEffect::Destructive, "rm -rf build"));
        let outside = format!("{OUTSIDE_SANDBOX_TAG} git push");
        let mut asks_out = approval("a3", ToolEffect::Destructive, &outside);
        if let EngineEvent::ApprovalRequest { command, .. } = &mut asks_out {
            *command = koda_core::tools::approval_command(
                "Bash",
                &serde_json::json!({"command": "git push", "outside_sandbox": true}),
                std::path::Path::new("/work"),
            );
        }
        sink.emit(asks_out);
        sink.emit(EngineEvent::AskUserRequest {
            id: "q1".into(),
            tool_call_id: "call-q1".into(),
            question: "which file?".into(),
            options: vec![],
        });
        sink.emit(EngineEvent::LoopCapReached {
            id: "c1".into(),
            cap: 200,
            recent_tools: vec![],
        });

        let decision = |command| match command {
            Ok(EngineCommand::ApprovalResponse { decision, .. }) => decision,
            other => panic!("expected an approval, got {other:?}"),
        };
        assert_eq!(decision(commands.try_recv()), ApprovalDecision::Approve);
        assert!(matches!(
            decision(commands.try_recv()),
            ApprovalDecision::RejectAuto { reason } if reason.contains("destructive action")
        ));
        assert!(matches!(
            decision(commands.try_recv()),
            ApprovalDecision::RejectAuto { reason } if reason.contains("outside the sandbox")
        ));
        assert!(matches!(
            commands.try_recv(),
            Ok(EngineCommand::AskUserResponse { ref id, ref answer }) if id == "q1" && answer.is_empty()
        ));
        assert!(matches!(
            commands.try_recv(),
            Ok(EngineCommand::LoopDecision { ref id, action: LoopContinuation::Continue200 })
                if id == "c1"
        ));
        assert!(commands.try_recv().is_err(), "no extra commands");

        // Each request is still sent, and resolved straight after.
        let sent: Vec<_> = drain(&mut events)
            .into_iter()
            .map(|m| match m {
                Outgoing::Request(r) => r.method(),
                Outgoing::Notification(n) => n.method(),
                Outgoing::Joined { .. } => "joined",
            })
            .collect();
        let pairs = ["item/toolCall/requestApproval", "serverRequest/resolved"];
        assert_eq!(sent[..2], pairs);
        assert_eq!(sent.len(), 10, "{sent:?}");
        assert!(sink.open_requests.lock().unwrap().is_empty());
    }

    #[test]
    fn with_a_client_to_ask_the_request_waits() {
        let (sink, mut events) = sink(None);
        assert!(sink.can_ask());
        sink.emit(approval("a1", ToolEffect::LocalMutation, "write a.txt"));
        let sent = drain(&mut events);
        assert!(
            matches!(sent.as_slice(), [Outgoing::Request(_)]),
            "{sent:?}"
        );
        assert_eq!(sink.open_requests.lock().unwrap().len(), 1);
    }

    /// A turn dropped where it stood after a cancel ends `interrupted`, and
    /// says on `turn/completed` that it didn't stop cleanly.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_turn_that_returns_an_error_says_so_on_turn_completed() {
        let (sink, mut events) = sink(None);
        sink.emit(EngineEvent::TurnStart {
            turn_id: "t1".into(),
        });
        sink.emit(EngineEvent::TurnEnd {
            turn_id: "t1".into(),
            reason: TurnEndReason::Cancelled,
        });
        // Held until the turn has returned.
        assert!(drain(&mut events).iter().all(|m| !matches!(
            m,
            Outgoing::Notification(ServerNotification::TurnCompleted(_))
        )));
        sink.end_turn(Some(
            "the turn did not stop within 5s of being cancelled".into(),
        ))
        .await;
        let sent = drain(&mut events);
        let [Outgoing::Notification(ServerNotification::TurnCompleted(done))] = sent.as_slice()
        else {
            panic!("expected turn/completed, got {sent:?}");
        };
        assert_eq!(done.turn.status, TurnStatus::Interrupted);
        assert_eq!(
            done.turn.error.as_ref().unwrap().message,
            "the turn did not stop within 5s of being cancelled"
        );
    }
}
