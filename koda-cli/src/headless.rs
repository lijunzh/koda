//! One-shot runs: one prompt, one turn, then exit: `koda exec`. While the
//! model's background commands run, the run stays open for the turns the
//! thread starts when they end, as `claude -p` does.
//!
//! The run goes through the client API, as every Koda front end will: it
//! starts Koda's host in process, opens a thread whose requests Koda
//! answers itself (`approvalPolicy: never`), starts one turn and reads what
//! comes back. Koda approves what the mode allows, refuses destructive
//! actions and anything outside the sandbox, answers a question with nothing
//! and keeps going at the loop cap. Ctrl+C, SIGTERM and SIGHUP send
//! `turn/interrupt`, and so does a reader of stdout that is gone, as in `koda
//! exec … | head`. Exit code 0 is success, 1 failure, 143, 129 and 141 a run
//! ended by SIGTERM, SIGHUP and a closed pipe.
//!
//! ## Output
//!
//! - [`Output::Text`] (`koda exec`): the streamed reply on stdout,
//!   progress (tool calls, footer) on stderr, drawn from the protocol's
//!   notifications, as `codex exec`'s human output is. With
//!   `--output-schema`, stdout is the last reply alone.
//! - [`Output::Events`] (`koda exec --json`): stdout carries only JSON-RPC
//!   notifications from the client protocol (`koda-protocol`), one per
//!   line, as the host sends them: `thread/started`, the turn and its
//!   items, each server request followed by `serverRequest/resolved` with
//!   the answer Koda took, and `exec/summary` last. Deltas only with
//!   `--json-deltas`.

use koda_client::ServerEvent;
use koda_client::protocol::background::BackgroundTerminalsListParams;
use koda_client::protocol::goal::GoalStatus;
use koda_client::protocol::initialize::ClientInfo;
use koda_client::protocol::item::{
    FileUpdateChange, Item, OutputStream, PatchChangeKind, ToolCallStatus, ToolEffect,
};
use koda_client::protocol::mcp::{McpServerStartupState, McpServerStatusUpdatedNotification};
use koda_client::protocol::server::ExecSummary;
use koda_client::protocol::thread::{
    ApprovalPolicy, Thread, ThreadForkParams, ThreadResumeParams, ThreadStartParams, TokenUsage,
};
use koda_client::protocol::turn::{
    PlanStep, Turn, TurnInterruptParams, TurnStartParams, TurnStatus, Usage, UserInput,
};
use koda_client::protocol::{ServerNotification, ServerRequest, methods};
use koda_client::{InProcessClient, StartArgs};
use koda_config::TrustMode;
use koda_tui::input;
use koda_tui::protocol_text::{self, Tone};

use crate::pipes::{eprint, eprintln, print, println};
use crate::signals::{Signals, Stop, Terminal};

use anyhow::{Context, Result};
use std::collections::{BTreeMap, HashSet};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::Instant;

/// What a one-shot run writes to stdout. See the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// The reply as text.
    Text,
    /// The protocol's notifications, deltas included or not.
    Events {
        /// Whether to print `item/*/delta` notifications too.
        deltas: bool,
    },
}

/// One one-shot run.
#[derive(Debug, Clone)]
pub struct Run {
    /// The prompt.
    pub prompt: String,
    /// Whether the prompt was an argument, and not read from stdin.
    pub typed: bool,
    /// What was piped in beside it, sent after it as a `<stdin>` block.
    pub piped: Option<String>,
    /// Images `--image` attached, read already.
    pub images: Vec<input::ImageData>,
    /// What goes to stdout.
    pub output: Output,
    /// Where to write the last reply (`koda exec -o`).
    pub last_message: Option<PathBuf>,
    /// The JSON Schema the last reply must match (`--output-schema`).
    pub output_schema: Option<serde_json::Value>,
    /// What `--provider`, `--base-url` and `--model` named (a provider by
    /// its id or a name for it, a model by alias or id). The host fills in the rest: a new
    /// thread from the saved choice, a resumed one from its own, as
    /// `codex exec` does.
    pub named: Named,
}

/// What the command line named, each optional.
#[derive(Debug, Clone, Default)]
pub struct Named {
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    /// The mode `--mode` or `-c mode=` gave, which a resumed thread goes
    /// on in instead of its own.
    pub mode: Option<TrustMode>,
}

/// Run a single prompt and exit. `resume` is an earlier thread's id, or
/// the start of one; without one a new thread starts. `fork_cwd` is the
/// folder a fork opens in when the run names one; without it the server opens
/// the copy in the source's. Returns the process exit code (0 = success).
pub async fn run_headless(
    project_root: PathBuf,
    resume: Option<koda_tui::thread_id::Resume>,
    fork: bool,
    fork_cwd: Option<PathBuf>,
    run: Run,
    on_thread: Option<koda_tui::tui_app::ThreadHook>,
) -> Result<i32> {
    // `/goal <objective>` sets the thread's goal instead of sending a
    // message, and the run follows the goal's turns until it's no longer
    // active, as `claude -p "/goal …"` runs the loop to completion.
    let goal = goal_objective(&run.prompt);
    // In Plan Koda starts no turn on a goal, so the run would wait forever:
    // refused here, or once the thread says it is in Plan.
    let refuse_goal = |mode: Option<TrustMode>| {
        let refused = goal.is_some() && mode == Some(TrustMode::Plan);
        anyhow::ensure!(
            !refused,
            "A goal doesn't run in Plan mode: add `--mode auto`, or send a plain prompt."
        );
        Ok(())
    };
    refuse_goal(run.named.mode)?;
    // A goal is its text: these would be dropped, or fail the run at its end.
    if goal.is_some() {
        anyhow::ensure!(
            run.images.is_empty(),
            "A goal takes no image: send it with a plain prompt, or name the file in the goal."
        );
        anyhow::ensure!(
            run.output_schema.is_none(),
            "A goal doesn't go with --output-schema: its turns don't take one. Send a plain prompt."
        );
    }
    // Before the thread is opened: setting a goal clears the one it has, and
    // piped input is easily longer than a goal may be.
    if let Some(objective) = goal {
        koda_state::db::goals::validate_objective(&with_piped(objective, &run))
            .map_err(|why| anyhow::anyhow!("{why}, what is piped in included"))?;
    }
    let input = prompt_input(&run);

    let mut client = InProcessClient::start(StartArgs {
        config_file: koda_tui::user_config::file()?,
        home: koda_config::config_dir()?,
        project_root,
        client_info: ClientInfo {
            name: "koda-exec".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            title: None,
        },
    })
    .await?;
    let mut view = View::new(run.output);
    view.last_reply_only = run.output_schema.is_some();
    // A mistyped id (once, a llama-server pid) stops here, before the turn.
    let target = match &resume {
        Some(resume) => match koda_tui::thread_id::resolve_target(&client, resume).await {
            Ok(target) => Some(target),
            Err(e) => {
                client.shutdown().await;
                return Err(e);
            }
        },
        None => None,
    };
    // Refused before anything is opened, so no thread or copy is left.
    if goal.is_some() && run.named.mode.is_none() {
        let mode = mode_ahead(&client, target.as_deref()).await;
        if let Err(refused) = refuse_goal(mode) {
            client.shutdown().await;
            return Err(refused);
        }
    }
    // From here a signal stops the thread, and the commands it runs, instead
    // of killing Koda: one resumed on a goal or on background work may start
    // some as it opens.
    let mut signals = Signals::listen().context("couldn't listen for signals")?;
    // The `--oss` server's own watch would end Koda at once; the run leaves
    // the server as it returns.
    koda_oss::signals_taken();
    let terminal = Terminal::now();
    crate::pipes::watch();
    let opened = tokio::select! {
        biased;
        stop = signals.recv() => {
            if stop == Stop::Hangup {
                terminal.let_go();
            }
            client.shutdown().await;
            return Ok(stop.exit_code());
        }
        opened = open_thread(&client, &run, target, fork, fork_cwd) => opened?,
    };
    let thread_id = opened.id;
    view.thread = thread_id.clone();
    if let Some(on_thread) = on_thread {
        on_thread(&thread_id);
    }
    // `koda exec fork` without a prompt: the fork is all there is to do.
    if fork && run.prompt.is_empty() {
        while let Some(message) = client.try_next_event() {
            view.before_turn(&message);
        }
        if let Output::Text = run.output {
            println!("{thread_id}");
        }
        client.shutdown().await;
        return Ok(written(0));
    }
    // An open thread always says what it runs.
    let model = opened.model.unwrap_or_default();
    let provider = opened.model_provider.unwrap_or_default();
    // What starting the thread said: `thread/started`, and the context
    // window Koda assumed when the server didn't report one.
    while let Some(message) = client.try_next_event() {
        view.before_turn(&message);
    }

    let started = Instant::now();
    if let Err(refused) = refuse_goal(opened.mode) {
        client.shutdown().await;
        return Err(refused);
    }
    // A resumed thread's active goal is followed after the prompt, as
    // `codex exec` follows one: Koda goes on with it outside Plan, with goals
    // on. Not with an output schema, which the goal's turns don't take.
    let ignores_goal =
        goal.is_none() && (opened.mode == Some(TrustMode::Plan) || run.output_schema.is_some());
    let follow_goal = goal.is_some()
        || (!ignores_goal && goals_on(&client).await && goal_is_active(&client, &thread_id).await);
    let first_turn = match goal {
        Some(objective) => {
            set_goal(&client, &thread_id, &with_piped(objective, &run)).await?;
            None
        }
        None => Some(start_turn(&client, &thread_id, &run, input).await?),
    };
    let mut stopped_by = None;
    let mut interrupted_by_person = false;
    let completed = TurnLoop {
        requests: client.request_handle(),
        client: &mut client,
        view: &mut view,
        thread_id: &thread_id,
        output: run.output,
        signals,
        terminal,
        interrupted: false,
        stopped_by: &mut stopped_by,
        interrupted_by_person: &mut interrupted_by_person,
        prompt_turn: first_turn.as_ref().map(|turn| turn.id.clone()),
        // The turn a Ctrl+C stops: this run's, then each one the thread
        // starts for its goal or its background commands. `None` while
        // waiting.
        running: first_turn.map(|turn| turn.id),
        last: None,
        // Whether the goal set above, or the one the thread had, is
        // still being worked on.
        goal_active: follow_goal,
        next_goal_turn: None,
        ignores_goal,
    }
    .run()
    .await;
    let completed = match (completed, stopped_by) {
        (Ok(completed), _) => completed,
        // Before the goal's first turn there is none to end the run with.
        (Err(e), Some(stop)) => {
            tracing::warn!("the run was stopped by a signal, and ended with: {e:#}");
            client.shutdown().await;
            return Ok(stop.exit_code());
        }
        (Err(e), None) => return Err(e),
    };
    let label = ThreadLabel {
        id: &thread_id,
        provider: &provider,
        model: &model,
    };
    let code = finish_run(client, view, &run, completed, started, label).await?;
    // Ctrl+C ends the turn, and the run with it; SIGTERM and SIGHUP end the
    // process, which says so, as `claude -p` does: `timeout 60 koda exec …`
    // isn't a run that finished.
    let code = match interrupted_by_person {
        true => code,
        false => written(code),
    };
    Ok(stopped_by.map_or(code, Stop::exit_code))
}

/// The exit code of a run that ended with `code`: not success when its output
/// didn't get out.
fn written(code: i32) -> i32 {
    match crate::pipes::lost() {
        Some(lost) if code == 0 => Stop::Output(lost).exit_code(),
        _ => code,
    }
}

/// The prompt's parts: its text, then the paths it mentions, then its
/// images. What was piped in is a part of its own, not marked as typed.
/// `@path` mentions go to the host, which reads them; dragged-in images are
/// loaded here. Neither is looked for in what was piped in: an `@name` in a
/// diff or a log is no wish to attach a file.
fn prompt_input(run: &Run) -> Vec<UserInput> {
    let processed = input::process_input(&run.prompt);
    let prompt = if run.typed {
        UserInput::typed(processed.prompt)
    } else {
        UserInput::text(processed.prompt)
    };
    let images = run.images.iter().chain(&processed.images);
    std::iter::once(prompt)
        .chain(stdin_block(run).map(UserInput::text))
        .chain(processed.mentions.iter().map(UserInput::mention))
        .chain(images.map(|image| UserInput::image(&image.media_type, &image.base64)))
        .collect()
}

/// `text` with what was piped in after it, as `codex exec` puts it
/// (`prompt_with_stdin_context`).
fn with_piped(text: &str, run: &Run) -> String {
    match stdin_block(run) {
        Some(block) => format!("{text}\n\n{block}"),
        None => text.to_string(),
    }
}

/// What was piped in, between its markers.
fn stdin_block(run: &Run) -> Option<String> {
    let piped = run.piped.as_ref()?;
    let end = if piped.ends_with('\n') { "" } else { "\n" };
    Some(format!("<stdin>\n{piped}{end}</stdin>"))
}

/// The thread the run works in: a fork, a resumed one, or a new one.
async fn open_thread(
    client: &InProcessClient,
    run: &Run,
    resume: Option<String>,
    fork: bool,
    fork_cwd: Option<PathBuf>,
) -> Result<Thread> {
    // A provider goes by its id; `--provider` takes its name too.
    let provider = match run.named.provider.as_deref() {
        Some(typed) => Some(
            koda_tui::providers::Providers::fetch(client)
                .await
                .id_for(typed),
        ),
        None => None,
    };
    let opened = match (fork, resume) {
        // `koda exec fork`: a copy of the thread, opened, as `codex exec
        // fork` asks for `thread/fork`; flags override the copy's model.
        (true, Some(source)) => {
            client
                .request::<methods::ThreadFork>(ThreadForkParams {
                    thread_id: source,
                    approval_policy: Some(ApprovalPolicy::Never),
                    model_provider: provider,
                    base_url: run.named.base_url.clone(),
                    model: run.named.model.clone(),
                    // Without one, the server opens the copy in the
                    // source's folder, as Codex's `thread/fork` does.
                    cwd: fork_cwd.map(|cwd| cwd.display().to_string()),
                    config: koda_tui::tui_app::mode_config(run.named.mode),
                    ..Default::default()
                })
                .await?
                .thread
        }
        // `koda exec resume`, Codex's `thread/resume`: given flags win;
        // without them the thread keeps its own model, and always its
        // provider. The mode goes with the request, so it holds before a
        // goal or a background agent of the thread goes on.
        (_, Some(thread_id)) => {
            client
                .request::<methods::ThreadResume>(ThreadResumeParams {
                    thread_id,
                    base_url: run.named.base_url.clone(),
                    model: run.named.model.clone(),
                    approval_policy: Some(ApprovalPolicy::Never),
                    config: koda_tui::tui_app::mode_config(run.named.mode),
                    ..Default::default()
                })
                .await?
                .thread
        }
        // A new thread starts from the config, flags over it.
        (_, None) => {
            client
                .request::<methods::ThreadStart>(ThreadStartParams {
                    model_provider: provider,
                    base_url: run.named.base_url.clone(),
                    model: run.named.model.clone(),
                    approval_policy: Some(ApprovalPolicy::Never),
                    ..Default::default()
                })
                .await?
                .thread
        }
    };
    Ok(opened)
}

/// The mode the thread this run opens goes on in, when no flag names one:
/// a resumed thread's or a fork's source's own, else the one a new thread
/// starts in (`mode` in config.toml). `None` when the host doesn't say, and
/// the open thread's answer decides.
async fn mode_ahead(client: &InProcessClient, target: Option<&str>) -> Option<TrustMode> {
    use koda_client::protocol::config::ConfigReadParams;
    use koda_client::protocol::thread::ThreadReadParams;
    if let Some(id) = target {
        let read = client
            .request::<methods::ThreadRead>(ThreadReadParams {
                thread_id: id.to_string(),
                include_turns: false,
            })
            .await
            .ok()?;
        // One stored before threads kept a mode takes the new one's.
        if read.thread.mode.is_some() {
            return read.thread.mode;
        }
    }
    client
        .request::<methods::ConfigRead>(ConfigReadParams::default())
        .await
        .ok()?
        .config
        .mode
}

/// Send the run's prompt as the thread's first turn. A turn Koda started on
/// the thread's goal as it was resumed takes it as steering text instead,
/// as Codex's `turn/start` joins a running turn and `codex exec` follows the
/// goal from there.
async fn start_turn(
    client: &InProcessClient,
    thread_id: &str,
    run: &Run,
    input: Vec<UserInput>,
) -> Result<Turn> {
    let params = TurnStartParams {
        thread_id: thread_id.to_string(),
        input,
        client_user_message_id: None,
        mode: None,
        output_schema: run.output_schema.clone(),
    };
    // A turn that ends as the prompt joins it: the next start goes through.
    for _ in 0..3 {
        match client.request::<methods::TurnStart>(params.clone()).await {
            Ok(started) => return Ok(started.turn),
            Err(koda_client::RequestError::Server { error, .. })
                if error.message == "a turn is already running" =>
            {
                if let Some(turn) = join_goal_turn(client, &params).await? {
                    return Ok(turn);
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    anyhow::bail!("a turn is already running in this thread")
}

/// Give the prompt to the turn running in the thread (Koda's, on its goal)
/// as steering text; `None` when that turn ended first.
async fn join_goal_turn(
    client: &InProcessClient,
    params: &TurnStartParams,
) -> Result<Option<Turn>> {
    use koda_client::protocol::thread::ThreadReadParams;
    use koda_client::protocol::turn::TurnSteerParams;
    // Codex refuses a schema the running turn wasn't given.
    if params.output_schema.is_some() {
        anyhow::bail!(
            "Koda is working on this thread's goal, and a prompt with --output-schema \
             can't join its turn; run again once the goal's turn has ended"
        );
    }
    let read = client
        .request::<methods::ThreadRead>(ThreadReadParams {
            thread_id: params.thread_id.clone(),
            include_turns: true,
        })
        .await?;
    let Some(turn) = read
        .thread
        .turns
        .into_iter()
        .last()
        .filter(|turn| turn.status == TurnStatus::InProgress)
    else {
        return Ok(None);
    };
    let steered = client
        .request::<methods::TurnSteer>(TurnSteerParams {
            thread_id: params.thread_id.clone(),
            expected_turn_id: turn.id.clone(),
            input: params.input.clone(),
            client_user_message_id: None,
        })
        .await;
    match steered {
        Ok(_) => Ok(Some(turn)),
        // It ended, or another started: start again.
        Err(koda_client::RequestError::Server { .. }) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// The run's wait for its turn to end: what the host sends, and signals.
struct TurnLoop<'a> {
    client: &'a mut InProcessClient,
    view: &'a mut View,
    thread_id: &'a str,
    output: Output,
    signals: Signals,
    terminal: Terminal,
    requests: koda_client::RequestHandle,
    /// Whether a signal already asked the turn to stop.
    interrupted: bool,
    /// The signal that ends Koda once the turn has stopped, if one did.
    stopped_by: &'a mut Option<Stop>,
    /// Whether that was Ctrl+C, which ends the turn and not Koda. A `| tee` ends
    /// with the same Ctrl+C, so what is lost to it doesn't count.
    interrupted_by_person: &'a mut bool,
    /// The turn that has the run's prompt, until it completes. The goal of a
    /// resumed thread may have had one that ended before this one started.
    prompt_turn: Option<String>,
    running: Option<String>,
    last: Option<Turn>,
    goal_active: bool,
    /// When the run stops waiting for the goal's next turn, as `codex exec`
    /// gives the server 30 seconds to start it: one that never comes (goals
    /// turned off in config.toml) doesn't hold the run forever.
    next_goal_turn: Option<tokio::time::Instant>,
    /// Whether the run ends with its prompt's turn, whatever becomes of the
    /// thread's goal: in Plan, where Koda starts no turn on it, and with an
    /// output schema.
    ignores_goal: bool,
}

impl TurnLoop<'_> {
    /// Wait until the turn that ends the run completes.
    async fn run(mut self) -> Result<Turn> {
        loop {
            // Nobody reads what the run would go on to say. A turn that has said
            // it all is let end, and then a goal say whether it is done: another
            // turn for it would be for nobody.
            if let Some(lost) = crate::pipes::left()
                && !self.interrupted
                && !(self.view.said_all
                    && (self.running.is_some() || self.next_goal_turn.is_some()))
                && let Some(done) = self.on_signal(Stop::Output(lost))?
            {
                return Ok(done);
            }
            tokio::select! {
                // A signal wins over a turn that ends as it comes, so the exit
                // code says it, and a hangup lets go of the terminal before
                // anything more is printed.
                biased;
                stop = self.signals.recv() => {
                    if let Some(done) = self.on_signal(stop)? {
                        return Ok(done);
                    }
                }
                message = self.client.next_event() => match message {
                    Some(message) => {
                        if let Some(done) = self.on_event(message).await? {
                            return Ok(done);
                        }
                    }
                    None => anyhow::bail!("Koda's host stopped during the turn"),
                },
                // To the check above.
                () = crate::pipes::gone(), if !self.interrupted => {}
                // A failure, as `codex exec`'s: the goal isn't done.
                () = sleep_until(self.next_goal_turn), if self.next_goal_turn.is_some() => {
                    anyhow::bail!("timed out waiting for the goal's next turn to start");
                }
            }
        }
    }

    /// Whether `message` ends the goal; tracks the turn a Ctrl+C would stop
    /// and whether the goal is still active.
    fn track(&mut self, message: &ServerEvent) -> bool {
        // The thread's own: a sub-agent's turn, in its own
        // thread, isn't the one a Ctrl+C stops.
        if let ServerEvent::Notification(ServerNotification::TurnStarted(started)) = message
            && started.thread_id == self.thread_id
        {
            self.running = Some(started.turn.id.clone());
            self.next_goal_turn = None;
        }
        match message {
            ServerEvent::Notification(ServerNotification::ThreadGoalUpdated(update))
                if update.thread_id == self.thread_id && !self.ignores_goal =>
            {
                self.goal_active = update.goal.status == GoalStatus::Active;
                !self.goal_active
            }
            // Koda stopped starting the goal's turns: nobody is
            // here to send the next message, so the run ends.
            ServerEvent::Notification(ServerNotification::ThreadGoalHeld(held))
                if held.thread_id == self.thread_id =>
            {
                self.goal_active = false;
                true
            }
            _ => false,
        }
    }

    /// One thing the host sent: the turn that ends the run, if this is it.
    async fn on_event(&mut self, message: ServerEvent) -> Result<Option<Turn>> {
        let goal_ended = self.track(&message);
        let Some(done) = self.view.protocol(message) else {
            // A goal stopped between turns (blocked, its budget
            // used up) starts no turn: stop waiting for one,
            // unless background commands still will.
            if goal_ended && self.running.is_none() && self.last.is_some() {
                let listed = background(self.client, self.thread_id).await?;
                if !listed.waiting {
                    return Ok(Some(
                        self.last.take().context("no turn to end the run with")?,
                    ));
                }
            }
            return Ok(None);
        };
        self.running = None;
        if self.interrupted {
            return Ok(Some(done));
        }
        if self.prompt_turn.as_ref().is_some_and(|id| *id != done.id) {
            self.running.clone_from(&self.prompt_turn);
            return Ok(None);
        }
        self.prompt_turn = None;
        self.after_turn(done).await
    }

    /// A turn completed: the run ends with it, or waits for the next.
    async fn after_turn(&mut self, done: Turn) -> Result<Option<Turn>> {
        // As `claude -p` does, the run stays open while the
        // goal is active, or the model's background commands
        // run: each exit, or its time limit, starts a turn that
        // tells the model.
        //
        // Whether a goal goes on is the host's call, as in the
        // TUI, whatever the turn's status: a turn
        // `turn_token_budget` stopped leaves it active, and the
        // host starts the next turn, as Hermes and Codex go on
        // after a turn cut short by a limit. A failed turn
        // blocks it, and that update ends the run. The stream
        // says so in order; asking the host for the goal here
        // could answer from a later turn (the next turn had
        // already completed the goal), and the run ended on
        // this one.
        if self.goal_active {
            self.last = Some(done);
            // A goal waiting on background work starts its turn when
            // they end, however long they take.
            let waiting = background(self.client, self.thread_id).await?.waiting;
            self.next_goal_turn = (!waiting)
                .then(|| tokio::time::Instant::now() + std::time::Duration::from_secs(30));
            return Ok(None);
        }
        if done.status != TurnStatus::Completed {
            return Ok(Some(done));
        }
        let listed = background(self.client, self.thread_id).await?;
        if !listed.waiting {
            return Ok(Some(done));
        }
        if let Output::Text = self.output {
            let work: Vec<String> = listed
                .agents
                .iter()
                .map(|a| format!("agent {} ({})", a.agent_id, a.agent_name))
                .chain(listed.data.iter().map(|t| t.command.clone()))
                .collect();
            // A command that has exited, its output still arriving, is
            // waited for but no longer listed.
            if work.is_empty() {
                eprintln!("\x1b[2mWaiting for background work to finish\x1b[0m");
            } else {
                eprintln!(
                    "\x1b[2mWaiting for background work to finish: {}\x1b[0m",
                    work.join(", ")
                );
            }
        }
        self.last = Some(done);
        Ok(None)
    }

    /// Ctrl+C, SIGTERM, SIGHUP or a lost stdout: stop the running turn, or the
    /// wait between turns. The turn's commands stop with it, those in the background with
    /// the thread.
    fn on_signal(&mut self, stop: Stop) -> Result<Option<Turn>> {
        if stop == Stop::Hangup {
            self.terminal.let_go();
        }
        match stop {
            Stop::CtrlC => {
                *self.interrupted_by_person = true;
                // The `| tee` that ends with the same Ctrl+C may have been first.
                if matches!(self.stopped_by, Some(Stop::Output(_))) {
                    *self.stopped_by = None;
                }
            }
            _ => *self.stopped_by = Some(stop),
        }
        // Stopping already: a second signal only changes the exit code.
        if self.interrupted {
            return Ok(None);
        }
        if !matches!(stop, Stop::Output(_)) {
            eprintln!("\n\x1b[33m\u{26a0} Interrupted\x1b[0m");
        }
        // Waiting between turns: stop waiting. The background
        // commands stop with the thread.
        let Some(turn_id) = self.running.clone() else {
            return Ok(Some(
                self.last.take().context("no turn to end the run with")?,
            ));
        };
        // Answered once the turn has stopped. The turn bounds its
        // own wind-down, so this can't hang the run.
        let requests = self.requests.clone();
        let params = TurnInterruptParams {
            thread_id: self.thread_id.to_string(),
            turn_id,
        };
        tokio::spawn(async move { requests.request::<methods::TurnInterrupt>(params).await });
        self.interrupted = true;
        Ok(None)
    }
}

/// Which thread the run used, for its summary.
struct ThreadLabel<'a> {
    id: &'a str,
    provider: &'a str,
    model: &'a str,
}

/// Everything after the turn: the last message, the output schema check, the
/// summary, and the exit code.
async fn finish_run(
    mut client: InProcessClient,
    mut view: View,
    run: &Run,
    completed: Turn,
    started: Instant,
    label: ThreadLabel<'_>,
) -> Result<i32> {
    // What the host sent before it answered the last check, such as the
    // goal's final update, still belongs to the run.
    while let Some(message) = client.try_next_event() {
        view.protocol(message);
    }
    let elapsed_ms = started.elapsed().as_millis() as u64;

    let response = view.stats.last_reply.clone().unwrap_or_default();
    if let Some(path) = &run.last_message
        && let Err(e) = std::fs::write(path, &response)
    {
        let why = format!("couldn't write the last message to {}: {e}", path.display());
        eprintln!("Error: {why}");
        view.stats.output_write_error = Some(why);
    }

    // On a terminal it has been read on stderr, as `codex exec` takes it.
    let both_seen = std::io::stdout().is_terminal() && std::io::stderr().is_terminal();
    if let Output::Text = run.output
        && view.last_reply_only
        && !both_seen
        && let Some(reply) = &view.stats.last_reply
    {
        println!("{reply}");
    }

    // A turn that returned an error, such as one dropped where it stood
    // after a cancel, says so on `turn/completed`.
    let result: Result<()> = match &completed.error {
        Some(error) if completed.status != TurnStatus::Failed => {
            Err(anyhow::anyhow!(error.message.clone()))
        }
        _ => Ok(()),
    };
    // A completed run whose reply doesn't match `--output-schema` fails.
    if let Some(schema) = &run.output_schema
        && result.is_ok()
        && run_failure(&result, &view.stats).is_none()
    {
        view.stats.schema_mismatch = crate::output_schema::mismatch(schema, &response)
            .map(|why| format!("the last reply doesn't match --output-schema: {why}"));
        if let Some(why) = &view.stats.schema_mismatch {
            eprintln!("Error: {why}");
        }
    }
    if let Output::Events { .. } = run.output {
        // Usage is the host's latest count, sent after every model call,
        // so it holds for failed and cancelled turns too.
        let outcome = RunOutcome {
            result: &result,
            thread_id: label.id,
            provider: label.provider,
            model: label.model,
            elapsed_ms,
            stats: &view.stats,
        };
        view.print(&ServerEvent::Notification(ServerNotification::ExecSummary(
            exec_summary(outcome),
        )));
    }
    client.shutdown().await;

    match result {
        // A failed turn has said why (above); just fail the exit code.
        Ok(()) => Ok(i32::from(run_failure(&Ok(()), &view.stats).is_some())),
        Err(e) => {
            eprintln!("Error: {e}");
            Ok(1)
        }
    }
}

// ---------------------------------------------------------------------------
// Run summary: `exec/summary`
// ---------------------------------------------------------------------------

/// Per-run counters, from the turn's notifications.
#[derive(Debug, Clone, Default, PartialEq)]
struct RunStats {
    /// Top-level tool calls by tool name.
    tool_calls: BTreeMap<String, u64>,
    /// Tool calls made by sub-agents, by tool name.
    sub_agent_tool_calls: BTreeMap<String, u64>,
    /// How the turn ended, and why if it failed.
    turn_end: Option<(TurnStatus, Option<String>)>,
    /// Why the last reply doesn't match `--output-schema`, if it doesn't.
    schema_mismatch: Option<String>,
    output_write_error: Option<String>,
    /// The thread's latest token counts (`thread/tokenUsage/updated`),
    /// by agent: everything since it was created, a resumed thread's
    /// earlier turns and sub-agents included.
    usage: TokenUsage,
    /// The last reply of the thread's own, as `codex exec` takes its
    /// final agent message: none unless the turn completed.
    last_reply: Option<String>,
}

/// Everything a summary needs once the turn is over.
struct RunOutcome<'a> {
    result: &'a Result<()>,
    thread_id: &'a str,
    provider: &'a str,
    model: &'a str,
    elapsed_ms: u64,
    stats: &'a RunStats,
}

/// What a failed turn says: its error, or that it failed.
fn failed_turn_message(turn: &Turn) -> String {
    turn.error
        .as_ref()
        .map(|e| e.message.clone())
        .unwrap_or_else(|| "the turn failed".to_string())
}

/// Why the run failed, if it did. A turn the engine cut short on a warning
/// (provider server error, image rejection, dropped connection) still
/// returns, but ends `failed`, so it counts too.
fn run_failure(result: &Result<()>, stats: &RunStats) -> Option<String> {
    match (result, &stats.turn_end) {
        (Err(e), _) => Some(format!("{e:#}")),
        (Ok(()), Some((TurnStatus::Failed, error))) => Some(
            error
                .clone()
                .unwrap_or_else(|| "the turn failed".to_string()),
        ),
        (Ok(()), _) => stats
            .schema_mismatch
            .clone()
            .or_else(|| stats.output_write_error.clone()),
    }
}

/// `koda exec --json`'s last line.
fn exec_summary(outcome: RunOutcome<'_>) -> ExecSummary {
    let failure = run_failure(outcome.result, outcome.stats);
    let by_agent = &outcome.stats.usage.by_agent;
    let mut usage = Usage::default();
    for agent in by_agent.values() {
        usage.input_tokens += agent.input_tokens;
        usage.cached_input_tokens += agent.cached_input_tokens;
        usage.cache_write_input_tokens += agent.cache_write_input_tokens;
        usage.output_tokens += agent.output_tokens;
        usage.reasoning_output_tokens += agent.reasoning_output_tokens;
        usage.model_calls += agent.model_calls;
        usage.web_search_requests += agent.web_search_requests;
    }
    ExecSummary {
        thread_id: outcome.thread_id.to_string(),
        success: failure.is_none(),
        error: failure,
        model_provider: outcome.provider.to_string(),
        model: outcome.model.to_string(),
        response: outcome.stats.last_reply.clone().unwrap_or_default(),
        turn_status: outcome.stats.turn_end.as_ref().map(|(status, _)| *status),
        duration_ms: outcome.elapsed_ms,
        usage,
        usage_by_agent: by_agent.clone(),
        tool_calls: outcome.stats.tool_calls.clone(),
        sub_agent_tool_calls: outcome.stats.sub_agent_tool_calls.clone(),
    }
}

// ---------------------------------------------------------------------------
// View — what the run prints, and the counts its summary reports
// ---------------------------------------------------------------------------

/// The objective of a `/goal <objective>` prompt.
fn goal_objective(prompt: &str) -> Option<&str> {
    prompt
        .trim()
        .strip_prefix("/goal ")
        .map(str::trim)
        .filter(|objective| !objective.is_empty())
}

/// Whether Koda keeps goals going (`goals` in config.toml, on when unset).
async fn goals_on(client: &InProcessClient) -> bool {
    use koda_client::protocol::config::ConfigReadParams;
    client
        .request::<methods::ConfigRead>(ConfigReadParams::default())
        .await
        .map_or(true, |read| read.config.goals != Some(false))
}

/// Whether the thread's goal is active.
async fn goal_is_active(client: &InProcessClient, thread_id: &str) -> bool {
    use koda_client::protocol::goal::ThreadGoalGetParams;
    client
        .request::<methods::ThreadGoalGet>(ThreadGoalGetParams {
            thread_id: thread_id.to_string(),
        })
        .await
        .ok()
        .and_then(|got| got.goal)
        .is_some_and(|goal| goal.status == GoalStatus::Active)
}

/// Wait until `deadline`; never without one.
async fn sleep_until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// Set the thread's goal to `objective`, replacing any it has, as the
/// TUI's `/goal <objective>` does; the host then starts its turns.
async fn set_goal(client: &InProcessClient, thread_id: &str, objective: &str) -> Result<()> {
    use koda_client::protocol::goal::{ThreadGoalClearParams, ThreadGoalSetParams};
    client
        .request::<methods::ThreadGoalClear>(ThreadGoalClearParams {
            thread_id: thread_id.to_string(),
        })
        .await?;
    client
        .request::<methods::ThreadGoalSet>(ThreadGoalSetParams {
            thread_id: thread_id.to_string(),
            objective: Some(objective.to_string()),
            status: Some(GoalStatus::Active),
            token_budget: None,
        })
        .await?;
    Ok(())
}

/// The thread's background commands, and whether a turn will start for them.
async fn background(
    client: &InProcessClient,
    thread_id: &str,
) -> Result<koda_client::protocol::background::BackgroundTerminalsListResponse> {
    Ok(client
        .request::<methods::ThreadBackgroundTerminalsList>(BackgroundTerminalsListParams {
            thread_id: thread_id.to_string(),
        })
        .await?)
}

/// Lines from the start of a new file shown in its diff.
const NEW_FILE_LINES: usize = 60;

struct View {
    output: Output,
    stats: RunStats,
    /// The plan as last sent, to say how the next one changed it.
    plan: Vec<PlanStep>,
    /// Calls Koda was asked about: one declined after that was refused, not
    /// blocked.
    asked: HashSet<String>,
    /// Characters of the reply, for a footer when the provider reports no
    /// output tokens.
    reply_chars: usize,
    /// `InvokeAgent` calls whose agent isn't named yet: named once it shows
    /// it started (a call of its own, a notice, or an answer), so a call
    /// refused before it started names none.
    agents: std::collections::HashMap<String, (String, &'static str)>,
    /// Whether an error that ends the turn was printed, so a failed turn's
    /// own error isn't printed twice (the TUI's `error_shown`).
    error_shown: bool,
    /// Whether the thread's last item was a whole reply: nothing has begun since.
    said_all: bool,
    /// With `--output-schema`, stdout carries the last reply alone, once the
    /// run ends, as `codex exec` prints it: a reply before it, or one that
    /// didn't match the schema, would break the script reading the JSON.
    /// Those go to stderr.
    last_reply_only: bool,
    /// The run's thread. A sub-agent's turn comes in its own thread, as
    /// a Codex child thread's does; empty until the thread is open.
    thread: String,
}

impl View {
    fn new(output: Output) -> Self {
        Self {
            output,
            stats: RunStats::default(),
            plan: Vec::new(),
            asked: HashSet::new(),
            reply_chars: 0,
            agents: std::collections::HashMap::new(),
            error_shown: false,
            said_all: false,
            last_reply_only: false,
            thread: String::new(),
        }
    }

    /// Whether `thread` is the run's own, not a sub-agent's.
    fn own(&self, thread: &str) -> bool {
        self.thread.is_empty() || thread == self.thread
    }

    /// Write one protocol message to stdout.
    fn print(&self, message: &ServerEvent) {
        if let Output::Events { deltas: false } = self.output
            && message.is_delta()
        {
            return;
        }
        // For a client that lists threads; a run has the one, and its
        // turn says the same.
        if matches!(
            message,
            ServerEvent::Notification(
                ServerNotification::ThreadStatusChanged(_)
                    | ServerNotification::ThreadSummaryUpdated(_)
            )
        ) {
            return;
        }
        match message.to_json() {
            Ok(text) => println!("{text}"),
            Err(e) => tracing::warn!("exec --json: failed to serialize a message: {e}"),
        }
    }

    /// What starting the thread said. Text shows its warnings on stderr,
    /// like every other notice: stdout carries only the answer.
    fn before_turn(&mut self, message: &ServerEvent) {
        // A resumed thread's stored counts come as it opens.
        self.record(message);
        match (self.output, message) {
            (Output::Events { .. }, _) => self.print(message),
            (Output::Text, ServerEvent::Notification(ServerNotification::Warning(w))) => {
                eprintln!("\x1b[33m  \u{26a0} {}\x1b[0m", w.message);
            }
            (Output::Text, ServerEvent::Notification(ServerNotification::ConfigWarning(w))) => {
                eprintln!("\x1b[33m  \u{26a0} {}\x1b[0m", w.summary);
            }
            (
                Output::Text,
                ServerEvent::Notification(ServerNotification::McpServerStatusUpdated(update)),
            ) => mcp_unavailable(update),
            (Output::Text, _) => {}
        }
    }

    /// One protocol message during the turn: counted for the summary, and
    /// printed as JSON or drawn as text. Returns the turn once it has
    /// completed.
    fn protocol(&mut self, message: ServerEvent) -> Option<Turn> {
        self.record(&message);
        match self.output {
            Output::Events { .. } => self.print(&message),
            Output::Text => self.render(&message),
        }
        match message {
            ServerEvent::Notification(ServerNotification::TurnCompleted(done))
                if self.own(&done.thread_id) =>
            {
                Some(done.turn)
            }
            _ => None,
        }
    }

    fn record(&mut self, message: &ServerEvent) {
        match message {
            ServerEvent::Notification(ServerNotification::TurnStarted(started))
                if self.own(&started.thread_id) =>
            {
                self.said_all = false;
            }
            ServerEvent::Notification(ServerNotification::ItemStarted(started)) => {
                if self.own(&started.thread_id) {
                    self.said_all = false;
                }
                if let Item::ToolCall { tool, .. } = &started.item {
                    let counts = if !self.own(&started.thread_id) {
                        &mut self.stats.sub_agent_tool_calls
                    } else {
                        &mut self.stats.tool_calls
                    };
                    *counts.entry(tool.clone()).or_default() += 1;
                }
            }
            ServerEvent::Notification(ServerNotification::ThreadTokenUsageUpdated(updated))
                if self.own(&updated.thread_id) =>
            {
                self.stats.usage = updated.token_usage.clone();
            }
            ServerEvent::Notification(ServerNotification::ItemCompleted(done))
                if self.own(&done.thread_id) =>
            {
                if let Item::AgentMessage { text, phase, .. } = &done.item {
                    self.stats.last_reply = Some(text.clone());
                    // Not one that was cut off, which starts over.
                    self.said_all =
                        *phase == Some(koda_client::protocol::item::MessagePhase::FinalAnswer);
                }
            }
            ServerEvent::Notification(ServerNotification::TurnCompleted(done))
                if self.own(&done.thread_id) =>
            {
                // Only a completed turn has a final reply, as in `codex
                // exec`: a failed one's partial reply was discarded.
                if done.turn.status != TurnStatus::Completed {
                    self.stats.last_reply = None;
                }
                self.stats.turn_end = Some((
                    done.turn.status,
                    done.turn.error.as_ref().map(|e| e.message.clone()),
                ));
            }
            _ => {}
        }
    }

    /// The text output. The streamed reply goes to stdout; everything else
    /// to stderr.
    fn render(&mut self, message: &ServerEvent) {
        match message {
            ServerEvent::Request(request) => self.render_request(request),
            ServerEvent::Notification(notification) => self.render_notification(notification),
        }
    }

    fn render_request(&mut self, request: &ServerRequest) {
        match request {
            ServerRequest::ToolCallApproval { params, .. } => {
                self.asked.insert(params.item_id.clone());
                // Koda refuses these itself when nobody is there to ask.
                if params.effect == ToolEffect::Destructive {
                    eprintln!(
                        "\x1b[31m  \u{2717} Rejected destructive action: {} \u{2014} {}\x1b[0m",
                        params.tool, params.detail
                    );
                }
            }
            ServerRequest::UserInput { params, .. } => {
                eprintln!(
                    "[koda] AskUser (no interactive thread): {}",
                    params.question
                );
            }
            ServerRequest::LoopCap { .. } => {}
            // The host declines these itself when nobody is there to ask.
            ServerRequest::McpServerElicitation { params, .. } => {
                eprintln!(
                    "[koda] {} asked for input (no interactive thread): {}",
                    params.server_name, params.message
                );
            }
        }
    }

    fn render_notification(&mut self, notification: &ServerNotification) {
        match notification {
            ServerNotification::AgentMessageDelta(delta) if self.own(&delta.thread_id) => {
                self.reply_chars += delta.delta.chars().count();
                if self.last_reply_only {
                    eprint!("{}", delta.delta);
                } else {
                    print!("{}", delta.delta);
                }
            }
            // A sub-agent's turn, in its own thread: its calls only, under
            // its call (whose id a blocking one's turn has).
            ServerNotification::ItemStarted(started) if !self.own(&started.thread_id) => {
                self.name_agent(&started.turn_id);
                if let Item::ToolCall { tool, .. } = &started.item {
                    eprintln!("\x1b[36m    \u{26a1} {tool}\x1b[0m");
                }
            }
            ServerNotification::ItemCompleted(done) if !self.own(&done.thread_id) => {}
            ServerNotification::ItemStarted(started) => self.render_item_started(&started.item),
            ServerNotification::ItemCompleted(done) => self.render_item_completed(&done.item),
            ServerNotification::ToolCallOutputDelta(delta) => {
                let line = delta.delta.trim_end_matches('\n');
                match delta.stream {
                    OutputStream::Stderr => eprintln!("  \u{2502}e {line}"),
                    OutputStream::Stdout => eprintln!("  \u{2502} {line}"),
                }
            }
            ServerNotification::ToolCallProgress(progress) => {
                self.name_agent(&progress.item_id);
                eprintln!("\x1b[36m    {}\x1b[0m", progress.message);
            }
            ServerNotification::TurnPlanUpdated(updated) => {
                let (added, changed, removed) =
                    protocol_text::plan_change(&self.plan, &updated.plan);
                eprintln!(
                    "\x1b[2m  [todos] +{added} ~{changed} -{removed} ({} total)\x1b[0m",
                    updated.plan.len()
                );
                self.plan = updated.plan.clone();
            }
            ServerNotification::TurnLoopGuard(guard) => {
                notice((
                    Tone::Warn,
                    protocol_text::loop_guard(guard.action, &guard.detail),
                ));
            }
            ServerNotification::Warning(w) => notice((Tone::Warn, w.message.clone())),
            ServerNotification::McpServerStatusUpdated(update) => mcp_unavailable(update),
            ServerNotification::ThreadGoalUpdated(_)
            | ServerNotification::ThreadGoalHeld(_)
            | ServerNotification::ThreadGoalJudged(_) => render_goal(notification),
            // A retry's notice says what happened and when Koda tries again.
            ServerNotification::Error(e) if e.will_retry => {
                notice((Tone::Warn, e.error.message.clone()));
            }
            ServerNotification::Error(e) => {
                eprintln!("\x1b[31m  \u{2717} {}\x1b[0m", e.error.message);
                self.error_shown = true;
            }
            // A failed turn says why, as Codex's `exec` prints `ERROR:` for
            // one and Koda's TUI shows the turn's error: a turn that ends on
            // an error the host sent no notice for (a rejected key, retries
            // run out) would otherwise exit 1 with nothing said.
            ServerNotification::TurnCompleted(done)
                if done.turn.status == TurnStatus::Failed && !self.error_shown =>
            {
                eprintln!(
                    "\x1b[31m  \u{2717} {}\x1b[0m",
                    failed_turn_message(&done.turn)
                );
                self.error_shown = true;
            }
            ServerNotification::TurnCompleted(done)
                if done.turn.status == TurnStatus::Completed =>
            {
                self.render_turn_footer(&done.turn);
            }
            _ => {}
        }
    }

    fn render_item_started(&mut self, item: &Item) {
        let indent = "  ";
        match item {
            Item::Reasoning { .. } => {
                eprintln!("\x1b[90m  \u{1f4ad} thinking...\x1b[0m");
            }
            Item::ToolCall {
                id,
                tool,
                arguments,
                ..
            } => {
                eprintln!("\x1b[36m{indent}\u{26a1} {tool}\x1b[0m");
                if tool == "InvokeAgent"
                    && let Some(agent) = arguments["agent_name"].as_str()
                {
                    self.agents.insert(id.clone(), (agent.to_string(), indent));
                }
            }
            item @ Item::ContextCompaction { .. } => {
                if let Some(line) = protocol_text::compaction_started(item) {
                    notice(line);
                }
            }
            _ => {}
        }
    }

    fn render_item_completed(&mut self, item: &Item) {
        match item {
            Item::AgentMessage { .. } if self.last_reply_only => eprintln!(),
            Item::AgentMessage { .. } => println!(),
            item @ Item::ContextCompaction { .. } => {
                if let Some(line) = protocol_text::compaction_done(item) {
                    notice(line);
                }
            }
            Item::ToolCall {
                id,
                tool,
                status,
                output,
                detail,
                changes,
                ..
            } => match status {
                ToolCallStatus::Completed | ToolCallStatus::Failed => {
                    if *status == ToolCallStatus::Completed {
                        self.name_agent(id);
                    }
                    self.agents.remove(id);
                    let mark = if *status == ToolCallStatus::Completed {
                        "\x1b[32m  \u{2713}"
                    } else {
                        "\x1b[31m  \u{2717}"
                    };
                    eprintln!("{mark} {tool}\x1b[0m");
                    print_output(output.as_deref().unwrap_or(""));
                }
                // Blocked without asking: what it would have done.
                ToolCallStatus::Declined if !self.asked.contains(id) => {
                    if let Some(detail) = detail {
                        eprintln!("\x1b[33m  \u{1f50d} Would execute: {detail}\x1b[0m");
                    }
                    for change in changes {
                        print_change(change);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn render_turn_footer(&self, turn: &Turn) {
        let tokens = match turn.usage.as_ref().map(|u| u.output_tokens) {
            Some(tokens) if tokens > 0 => tokens,
            _ => (self.reply_chars / 4) as u64,
        };
        let secs = turn.duration_ms.unwrap_or(0) as f64 / 1000.0;
        let rate = if secs > 0.0 {
            tokens as f64 / secs
        } else {
            0.0
        };
        eprintln!("\x1b[90m  {tokens} tokens \u{00b7} {secs:.1}s \u{00b7} {rate:.0} t/s\x1b[0m");
    }
}

/// The goal's state and the evaluator's checks, as the TUI shows them.
fn render_goal(notification: &ServerNotification) {
    match notification {
        ServerNotification::ThreadGoalUpdated(update) => {
            let status = match update.goal.status {
                GoalStatus::Active => "active",
                GoalStatus::Paused => "paused",
                GoalStatus::Blocked => "blocked",
                GoalStatus::BudgetLimited => "budget used up",
                GoalStatus::Complete => "complete",
            };
            eprintln!("\x1b[2mGoal ({status}): {}\x1b[0m", update.goal.objective);
        }
        ServerNotification::ThreadGoalHeld(held) => notice((
            Tone::Warn,
            format!(
                "Goal on hold: {} turns in a row ran no tool, so Koda stopped.",
                held.turns
            ),
        )),
        ServerNotification::ThreadGoalJudged(judged) => {
            use koda_client::protocol::goal::GoalVerdict;
            let verdict = match judged.verdict {
                GoalVerdict::Met => "met",
                GoalVerdict::NotYet => "not met yet",
                GoalVerdict::Impossible => "impossible",
            };
            let reason = judged.reason.as_deref().unwrap_or_default();
            eprintln!("\x1b[2mGoal check: {verdict}. {reason}\x1b[0m");
        }
        _ => {}
    }
}

impl View {
    /// Name the agent call `id` started, the first time it shows it ran.
    fn name_agent(&mut self, id: &str) {
        if let Some((agent, indent)) = self.agents.remove(id) {
            eprintln!("\x1b[35m{indent}\u{1f916} {agent}\x1b[0m");
        }
    }
}

/// A notice on stderr.
/// Say that an MCP server didn't start, and why, as `codex exec` warns: the
/// run goes on without its tools, which is otherwise invisible here.
fn mcp_unavailable(update: &McpServerStatusUpdatedNotification) {
    if update.status != McpServerStartupState::Failed {
        return;
    }
    let why = update.error.as_deref().unwrap_or("it failed to start");
    notice((
        Tone::Warn,
        format!("MCP server '{}' unavailable: {why}", update.name),
    ));
}

fn notice((tone, text): (Tone, String)) {
    match tone {
        Tone::Info => eprintln!("\x1b[36m  {text}\x1b[0m"),
        Tone::Warn => eprintln!("\x1b[33m  \u{26a0} {text}\x1b[0m"),
    }
}

/// A tool's output, its middle cut when it is long.
fn print_output(output: &str) {
    use koda_tui::truncate::{Truncated, truncate_for_display};
    match truncate_for_display(output) {
        Truncated::Full(_) => {
            for line in output.lines() {
                eprintln!("  \u{2502} {line}");
            }
        }
        Truncated::Split {
            head,
            tail,
            hidden,
            total,
        } => {
            for line in &head {
                eprintln!("  \u{2502} {line}");
            }
            eprintln!(
                "\x1b[2m{}\x1b[0m",
                koda_tui::truncate::separator(hidden, total)
            );
            for line in &tail {
                eprintln!("  \u{2502} {line}");
            }
        }
    }
}

/// A file change: a change's unified diff, or a new file's first lines.
fn print_change(change: &FileUpdateChange) {
    match change.kind {
        PatchChangeKind::Add => {
            eprintln!("  + {} (new file)", change.path);
            let lines: Vec<&str> = change.diff.lines().collect();
            for line in lines.iter().take(NEW_FILE_LINES) {
                eprintln!("  +{line}");
            }
            if lines.len() > NEW_FILE_LINES {
                eprintln!("  \u{2026} {} more lines", lines.len() - NEW_FILE_LINES);
            }
        }
        PatchChangeKind::Delete => eprintln!("  - {} (deleted)", change.path),
        PatchChangeKind::Update { .. } => {
            eprintln!("  ~ {}", change.path);
            for line in change.diff.lines() {
                eprintln!("  {line}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use koda_client::protocol::item::ItemStartedNotification;
    use koda_client::protocol::turn::{TurnCompletedNotification, TurnError};

    /// A call starting: the run's own, or a sub-agent's in its own thread
    /// (`s2`), whose turn has the sub-agent's call's id.
    fn tool_start(name: &str, sub_agent: bool) -> ServerEvent {
        ServerEvent::Notification(ServerNotification::ItemStarted(ItemStartedNotification {
            thread_id: if sub_agent { "s2" } else { "s1" }.into(),
            turn_id: if sub_agent { "call-task" } else { "t1" }.into(),
            item: Item::ToolCall {
                id: format!("call-{name}"),
                tool: name.into(),
                title: String::new(),
                arguments: serde_json::json!({}),
                effect: None,
                kind: None,
                status: ToolCallStatus::InProgress,
                output: None,
                detail: None,
                changes: Vec::new(),
                command_actions: Vec::new(),
                progress: Vec::new(),
                exit_code: None,
                duration_ms: None,
                receiver_thread_ids: Vec::new(),
                job_change: None,
                sent_message: None,
                mac_app_reading: None,
            },
            started_at_ms: 0,
        }))
    }

    fn turn_completed(status: TurnStatus, error: Option<&str>) -> ServerEvent {
        ServerEvent::Notification(ServerNotification::TurnCompleted(
            TurnCompletedNotification {
                thread_id: "s1".into(),
                turn: Turn {
                    id: "t1".into(),
                    status,
                    error: error.map(|message| TurnError {
                        message: message.into(),
                        code: None,
                    }),
                    usage: None,
                    duration_ms: None,
                    started_at: None,
                    completed_at: None,
                    items: Vec::new(),
                },
            },
        ))
    }

    #[test]
    fn stats_split_top_level_and_sub_agent_tool_calls() {
        let mut view = View::new(Output::Events { deltas: false });
        view.thread = "s1".into();
        for message in [
            tool_start("Read", false),
            tool_start("Read", false),
            tool_start("Edit", false),
            tool_start("Grep", true),
            turn_completed(TurnStatus::Completed, None),
        ] {
            view.record(&message);
        }

        let stats = view.stats;
        assert_eq!(
            stats.tool_calls,
            BTreeMap::from([("Edit".to_string(), 1), ("Read".to_string(), 2)])
        );
        assert_eq!(
            stats.sub_agent_tool_calls,
            BTreeMap::from([("Grep".to_string(), 1)])
        );
        assert_eq!(stats.turn_end, Some((TurnStatus::Completed, None)));
    }

    #[test]
    fn exec_summary_carries_the_run_and_its_metrics() {
        let main = Usage {
            input_tokens: 120,
            output_tokens: 30,
            model_calls: 2,
            ..Default::default()
        };
        let explore = Usage {
            input_tokens: 80,
            output_tokens: 10,
            model_calls: 1,
            ..Default::default()
        };
        let stats = RunStats {
            tool_calls: BTreeMap::from([("Read".to_string(), 2)]),
            sub_agent_tool_calls: BTreeMap::new(),
            turn_end: Some((TurnStatus::Completed, None)),
            schema_mismatch: None,
            output_write_error: None,
            usage: TokenUsage {
                by_agent: BTreeMap::from([
                    ("main".to_string(), main),
                    ("explore".to_string(), explore),
                ]),
                ..Default::default()
            },
            last_reply: Some("done".to_string()),
        };
        let result: Result<()> = Ok(());
        let summary = exec_summary(RunOutcome {
            result: &result,
            thread_id: "s1",
            provider: "mock",
            model: "mock-model",
            elapsed_ms: 42,
            stats: &stats,
        });

        assert!(summary.success);
        assert_eq!(summary.error, None);
        assert_eq!(summary.response, "done");
        assert_eq!(summary.thread_id, "s1");
        assert_eq!(summary.model, "mock-model");
        assert_eq!(summary.duration_ms, 42);
        assert_eq!(summary.turn_status, Some(TurnStatus::Completed));
        // The whole thread's, every agent's added up.
        assert_eq!(summary.usage.input_tokens, 200);
        assert_eq!(summary.usage.model_calls, 3);
        assert_eq!(summary.usage_by_agent["main"].output_tokens, 30);
        assert_eq!(summary.usage_by_agent["explore"].model_calls, 1);
        assert_eq!(summary.tool_calls["Read"], 2);
    }

    #[test]
    fn exec_summary_reports_errors() {
        let result: Result<()> = Err(anyhow::anyhow!("provider exploded"));
        let summary = exec_summary(RunOutcome {
            result: &result,
            thread_id: "s1",
            provider: "mock",
            model: "mock-model",
            elapsed_ms: 0,
            stats: &RunStats::default(),
        });
        assert!(!summary.success);
        assert_eq!(summary.error.as_deref(), Some("provider exploded"));
        assert_eq!(summary.turn_status, None);
    }

    /// A turn the engine ended early on a warning returns `Ok` but ends
    /// `failed`; the summary must report failure with that message
    /// (server error, image rejection, dropped connection all take this path).
    #[test]
    fn exec_summary_reports_early_stop_as_failure() {
        for message in [
            "Provider returned a server error: 500",
            "This model rejected the image attachment",
            "Stream failed mid-reply \u{2014} turn discarded (reset)",
        ] {
            let stats = RunStats {
                turn_end: Some((TurnStatus::Failed, Some(message.to_string()))),
                ..Default::default()
            };
            let result: Result<()> = Ok(());
            let summary = exec_summary(RunOutcome {
                result: &result,
                thread_id: "s1",
                provider: "mock",
                model: "mock-model",
                elapsed_ms: 0,
                stats: &stats,
            });
            assert!(!summary.success, "{message}");
            assert_eq!(summary.error.as_deref(), Some(message));
            assert_eq!(summary.turn_status, Some(TurnStatus::Failed));
            assert_eq!(run_failure(&result, &stats).as_deref(), Some(message));
        }
    }

    #[test]
    fn cancelled_turn_is_not_a_failure() {
        let stats = RunStats {
            turn_end: Some((TurnStatus::Interrupted, None)),
            ..Default::default()
        };
        assert_eq!(run_failure(&Ok(()), &stats), None);
    }
}
