//! Approval flow and user interaction during tool execution.
//!
//! Extracted from `tool_dispatch.rs` — handles the async request/response
//! dance for tool approvals and the `AskUser` tool. Both functions emit
//! an event via [`EngineSink`](crate::engine::EngineSink) and `select!` on the command channel,
//! respecting cancellation tokens for graceful shutdown.

use crate::engine::{ApprovalDecision, EngineCommand, EngineEvent, Steer};

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// A sub-agent's tool call that needs the person's yes, as Claude Code and
/// Codex ask in the main thread for a sub-agent, naming it.
#[derive(Debug, Clone)]
pub struct AgentApproval {
    /// Which agent asks (`explore`, `task`, ...).
    pub agent_name: String,
    /// A background agent's id; `None` for one its turn is waiting on.
    pub agent_id: Option<String>,
    /// The sub-agent's own thread, where its turn runs.
    pub thread_id: Option<String>,
    /// The sub-agent's tool call.
    pub tool_call_id: String,
    /// The tool.
    pub tool_name: String,
    /// What the call would do, in a line.
    pub detail: String,
    /// The command it would run, for a `Bash` call.
    pub command: Option<crate::tools::ApprovalCommand>,
    /// The file changes it would make.
    pub preview: Option<crate::preview::DiffPreview>,
    /// Why it needs a yes.
    pub effect: crate::tools::ToolEffect,
    /// Whether "allow for thread" may be answered.
    pub allow_for_session: bool,
    /// The folder "allow for thread" would cover: the notes vault, for an
    /// edit there ([`crate::trust::grant_root`]).
    pub grant_root: Option<std::path::PathBuf>,
}

/// Where a sub-agent's approval goes: the thread's client. Answered on a
/// reply of its own rather than the turn's inbox, so several sub-agents can
/// ask at once, and a background agent can ask while no turn runs.
#[async_trait::async_trait]
pub trait Approver: Send + Sync {
    /// The answer, or `None` when it can't be asked or got no answer (the
    /// client went away, or the request was withdrawn).
    async fn approve(&self, request: AgentApproval) -> Option<ApprovalDecision>;

    /// Whether a person can answer: not in `koda exec`.
    fn can_ask(&self) -> bool {
        true
    }

    /// The answer about a host off the proxy's allow-list
    /// ([`crate::network_approval`]), or `None` when nobody can be asked.
    async fn approve_network(
        &self,
        _request: crate::network_approval::NetworkApproval,
    ) -> Option<ApprovalDecision> {
        None
    }

    /// Keep `rules` for `repository` for good ([`crate::saved_commands`]);
    /// whether they were. By default nothing is kept beyond the thread.
    fn save_commands(&self, _repository: &std::path::Path, _rules: Vec<String>) -> bool {
        false
    }
}

/// The sub-agent a thread's turns run for. Its approvals go to the
/// thread's [`Approver`], naming it, as Claude Code and Codex ask in the main
/// thread for a sub-agent, rather than to the turn's own client.
#[derive(Debug, Clone)]
pub struct AskingAgent {
    /// Which agent asks (`explore`, `task`, ...).
    pub name: String,
    /// A background agent's id; `None` for one its caller's turn is waiting on.
    pub id: Option<String>,
    /// The sub-agent's own thread.
    pub thread_id: Option<String>,
    /// Set while it waits for an answer, for the background list.
    pub waiting: Option<crate::tools::bg_agents::Waiting>,
}

/// How a sub-agent's approval request ended.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AgentAnswer {
    /// The person answered; never [`ApprovalDecision::Cancel`], which is
    /// [`AgentAnswer::Stopped`].
    Decided(ApprovalDecision),
    /// Nobody could be asked: no client, or it went away.
    Nobody,
    /// The sub-agent was stopped: "No, and stop", or its token fired while
    /// it waited.
    Stopped,
}

/// Ask `approver` about `request` for `agent`. "No, and stop" cancels
/// `cancel`, the sub-agent's own token, as Codex's `cancel` ends the asking
/// thread's turn.
pub(crate) async fn ask_for_agent(
    approver: Option<&std::sync::Arc<dyn Approver>>,
    agent: &AskingAgent,
    request: AgentApproval,
    cancel: &CancellationToken,
) -> AgentAnswer {
    let Some(approver) = approver else {
        return AgentAnswer::Nobody;
    };
    let set_waiting = |on: bool| {
        if let Some(flag) = &agent.waiting {
            flag.set(on);
        }
    };
    set_waiting(true);
    let answer = tokio::select! {
        biased;
        () = cancel.cancelled() => None,
        decision = approver.approve(request) => Some(decision),
    };
    set_waiting(false);
    match answer {
        None => AgentAnswer::Stopped,
        Some(None) => AgentAnswer::Nobody,
        Some(Some(ApprovalDecision::Cancel)) => {
            cancel.cancel();
            AgentAnswer::Stopped
        }
        Some(Some(decision)) => AgentAnswer::Decided(decision),
    }
}

/// What a sub-agent is told when its call needed a yes and nobody could be
/// asked.
pub(crate) fn nobody_to_ask(tool: &str) -> String {
    format!(
        "[auto-rejected: '{tool}' needs the user's approval, and nobody could be asked. \
         Do without it, or leave it to the agent that started you.]"
    )
}

/// The engine's end of the command channel for one turn.
///
/// Steering text can arrive at any moment, but it can only join the
/// conversation between model calls: a user message can't sit between a tool
/// call and its result. So every read of the channel goes through here and
/// keeps the text in `steers`, which outlives the turn. What the turn didn't
/// use reaches the client through
/// [`KodaThread::take_queued_steers`](crate::thread::KodaThread::take_queued_steers).
pub(crate) struct CommandInbox<'a> {
    rx: &'a mut mpsc::Receiver<EngineCommand>,
    steers: &'a mut Vec<Steer>,
    /// Koda's own notices ([`EngineCommand::Notice`]), delivered with the
    /// steering text; the turn's alone.
    notices: Vec<String>,
}

impl<'a> CommandInbox<'a> {
    pub(crate) fn new(
        rx: &'a mut mpsc::Receiver<EngineCommand>,
        steers: &'a mut Vec<Steer>,
    ) -> Self {
        Self {
            rx,
            steers,
            notices: Vec::new(),
        }
    }

    /// Wait for the next command that isn't steering text.
    ///
    /// Cancel safe, like [`mpsc::Receiver::recv`], so waits can `select!` on it.
    pub(crate) async fn recv(&mut self) -> Option<EngineCommand> {
        loop {
            match self.rx.recv().await {
                Some(EngineCommand::QueueNext { steer }) => self.steers.push(steer),
                Some(EngineCommand::Notice { text }) => self.notices.push(text),
                other => return other,
            }
        }
    }

    /// Whether any steering text is waiting.
    pub(crate) fn has_steers(&mut self) -> bool {
        self.collect();
        !self.steers.is_empty()
    }

    /// Take the waiting messages, oldest first.
    pub(crate) fn take_steers(&mut self) -> Vec<Steer> {
        self.collect();
        std::mem::take(self.steers)
    }

    /// Put back `steers`, taken and not delivered, ahead of any that came
    /// since.
    pub(crate) fn put_back(&mut self, steers: Vec<Steer>) {
        self.steers.splice(..0, steers);
    }

    /// Take Koda's waiting notices, oldest first.
    pub(crate) fn take_notices(&mut self) -> Vec<String> {
        self.collect();
        std::mem::take(&mut self.notices)
    }

    /// Read the channel without waiting.
    ///
    /// Responses are only sent while a wait is reading the channel, so one
    /// seen here is stale and is discarded.
    fn collect(&mut self) {
        while let Ok(cmd) = self.rx.try_recv() {
            match cmd {
                EngineCommand::QueueNext { steer } => self.steers.push(steer),
                EngineCommand::Notice { text } => self.notices.push(text),
                other => {
                    // #1232 §6: name the variant instead of dumping
                    // `Discriminant(N)` (which forces devs to grep the source
                    // to figure out which `EngineCommand` integer N maps to)
                    // — and use `.kind()` rather than `{:?}` so
                    // potentially-sensitive payload fields (e.g.
                    // `AskUserResponse.answer`, `QueueNext.steer`) stay out of
                    // logs.
                    tracing::warn!(
                        "unexpected command outside a wait (discarded): {}",
                        other.kind()
                    );
                }
            }
        }
    }
}

/// Emit an `AskUserRequest` and wait for the user's typed response.
///
/// Returns `None` if the thread was interrupted or cancelled.
pub(crate) async fn handle_ask_user(
    sink: &dyn crate::engine::EngineSink,
    cmd_rx: &mut CommandInbox<'_>,
    cancel: &CancellationToken,
    tool_call_id: &str,
    args: &serde_json::Value,
) -> Option<String> {
    let question = args["question"].as_str().unwrap_or("").to_string();
    let options = crate::tools::ask_user::options(args);

    let request_id = uuid::Uuid::new_v4().to_string();
    sink.emit(EngineEvent::AskUserRequest {
        id: request_id.clone(),
        tool_call_id: tool_call_id.to_string(),
        question,
        options,
    });

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => match cmd {
                Some(EngineCommand::AskUserResponse { id, answer }) if id == request_id => {
                    return Some(answer);
                }
                Some(EngineCommand::Interrupt) => {
                    cancel.cancel();
                    return None;
                }
                None => return None,
                _ => continue, // ignore stale responses
            },
            _ = cancel.cancelled() => return None,
        }
    }
}

/// What a call asks about that a client may lay out itself, besides a command.
pub(crate) enum About {
    /// A message to another thread.
    Message(koda_protocol::message::ThreadMessageRequest),
    /// Closed files or a folder to open.
    Folders(koda_protocol::folders::FolderAccessRequest),
    /// The Mac's own apps to read.
    MacApps(koda_protocol::mac_apps::MacAppsRequest),
}

/// Emit an `ApprovalRequest` and wait for the user's decision.
///
/// `allow_for_session` says whether the user may answer "for this thread".
/// Returns `None` if the thread was interrupted or cancelled.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn request_approval(
    sink: &dyn crate::engine::EngineSink,
    cmd_rx: &mut CommandInbox<'_>,
    cancel: &CancellationToken,
    tool_call_id: &str,
    tool_name: &str,
    detail: &str,
    command: Option<crate::tools::ApprovalCommand>,
    about: Option<About>,
    preview: Option<crate::preview::DiffPreview>,
    effect: crate::tools::ToolEffect,
    allow_for_session: bool,
    grant_root: Option<std::path::PathBuf>,
) -> Option<ApprovalDecision> {
    let approval_id = uuid::Uuid::new_v4().to_string();
    let (mut message, mut folders, mut mac_apps) = (None, None, None);
    match about {
        Some(About::Message(about)) => message = Some(Box::new(about)),
        Some(About::Folders(about)) => folders = Some(Box::new(about)),
        Some(About::MacApps(about)) => mac_apps = Some(Box::new(about)),
        None => {}
    }
    sink.emit(EngineEvent::ApprovalRequest {
        id: approval_id.clone(),
        tool_call_id: tool_call_id.to_string(),
        tool_name: tool_name.to_string(),
        detail: detail.to_string(),
        command: command.map(Box::new),
        message,
        folders,
        mac_apps,
        preview,
        effect,
        allow_for_session,
        grant_root,
    });

    // The cancel goes first: a stop the user pressed outranks an answer
    // still queued, which would otherwise run the tool (an edit, a
    // sub-agent) after the turn was stopped about half the time.
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return None,
            cmd = cmd_rx.recv() => match cmd {
                // A no that stops the turn, as an interrupt does.
                Some(EngineCommand::ApprovalResponse {
                    id,
                    decision: ApprovalDecision::Cancel,
                }) if id == approval_id => {
                    cancel.cancel();
                    return None;
                }
                Some(EngineCommand::ApprovalResponse { id, decision }) if id == approval_id => {
                    return Some(decision);
                }
                Some(EngineCommand::Interrupt) => {
                    cancel.cancel();
                    return None;
                }
                None => return None,  // channel closed
                _ => continue,        // ignore stale responses
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::sink::TestSink;
    use crate::tools::ToolEffect;
    use koda_protocol::item::UserInputOption;
    use std::sync::Arc;
    use std::time::Duration;

    // ── CommandInbox ───────────────────────────────────────────────────────

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn recv_keeps_steers_and_returns_the_next_command() {
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let mut steers = Vec::new();
        let mut inbox = CommandInbox::new(&mut cmd_rx, &mut steers);
        for text in ["one", "two"] {
            let steer = text.into();
            cmd_tx
                .send(EngineCommand::QueueNext { steer })
                .await
                .unwrap();
        }
        cmd_tx.send(EngineCommand::Interrupt).await.unwrap();

        assert!(matches!(inbox.recv().await, Some(EngineCommand::Interrupt)));
        assert_eq!(inbox.take_steers(), ["one", "two"].map(Steer::from));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn take_steers_keeps_arrival_order_across_recv_and_the_channel() {
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let mut steers = Vec::new();
        let mut inbox = CommandInbox::new(&mut cmd_rx, &mut steers);
        let steer = |text: &str| EngineCommand::QueueNext { steer: text.into() };
        cmd_tx.send(steer("waited")).await.unwrap();
        cmd_tx.send(EngineCommand::Interrupt).await.unwrap();
        cmd_tx.send(steer("not waited")).await.unwrap();

        inbox.recv().await;
        assert!(inbox.has_steers());
        let taken = inbox.take_steers();
        assert_eq!(taken, ["waited", "not waited"].map(Steer::from));
        assert!(!inbox.has_steers());

        // Taken and not delivered, they go ahead of one that came since.
        cmd_tx.send(steer("later")).await.unwrap();
        assert!(inbox.has_steers());
        inbox.put_back(taken);
        let expected = ["waited", "not waited", "later"].map(Steer::from);
        assert_eq!(inbox.take_steers(), expected);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collecting_discards_a_stale_response() {
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let mut steers = Vec::new();
        let mut inbox = CommandInbox::new(&mut cmd_rx, &mut steers);
        cmd_tx
            .send(EngineCommand::ApprovalResponse {
                id: "old".into(),
                decision: ApprovalDecision::Approve,
            })
            .await
            .unwrap();

        assert!(!inbox.has_steers());
        assert!(cmd_rx.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn steers_outlive_the_inbox() {
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let mut steers = Vec::new();
        cmd_tx
            .send(EngineCommand::QueueNext {
                steer: "kept".into(),
            })
            .await
            .unwrap();
        cmd_tx.send(EngineCommand::Interrupt).await.unwrap();

        CommandInbox::new(&mut cmd_rx, &mut steers).recv().await;

        assert_eq!(steers, [Steer::from("kept")]);
    }

    // ── handle_ask_user ────────────────────────────────────────────────────

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ask_user_returns_answer() {
        let sink = Arc::new(TestSink::new());
        let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let cancel = CancellationToken::new();
        let args = serde_json::json!({"question": "Pick one?", "options": ["a", "b"]});

        let sink2 = Arc::clone(&sink);
        let cancel2 = cancel.clone();
        let task = tokio::spawn(async move {
            let mut rx = cmd_rx;
            let mut steers = Vec::new();
            let mut rx = CommandInbox::new(&mut rx, &mut steers);
            handle_ask_user(&*sink2, &mut rx, &cancel2, "call-1", &args).await
        });

        // Wait for AskUserRequest to be emitted, then reply with matching id.
        let id = sink
            .wait_for_map(Duration::from_secs(5), |e| match e {
                EngineEvent::AskUserRequest { id, .. } => Some(id.clone()),
                _ => None,
            })
            .await
            .expect("AskUserRequest not emitted");

        cmd_tx
            .send(EngineCommand::AskUserResponse {
                id,
                answer: "b".into(),
            })
            .await
            .unwrap();

        assert_eq!(task.await.unwrap(), Some("b".to_string()));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ask_user_emits_request_event_with_question_and_options() {
        let sink = Arc::new(TestSink::new());
        let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let cancel = CancellationToken::new();
        let args = serde_json::json!({
            "question": "Continue?",
            "options": [{"label": "yes", "description": "Go on with the plan."}, "no"]
        });

        let sink2 = Arc::clone(&sink);
        let cancel2 = cancel.clone();
        let _task = tokio::spawn(async move {
            let mut rx = cmd_rx;
            let mut steers = Vec::new();
            let mut rx = CommandInbox::new(&mut rx, &mut steers);
            handle_ask_user(&*sink2, &mut rx, &cancel2, "call-1", &args).await
        });

        let (q, opts) = sink
            .wait_for_map(Duration::from_secs(5), |e| match e {
                EngineEvent::AskUserRequest {
                    question, options, ..
                } => Some((question.clone(), options.clone())),
                _ => None,
            })
            .await
            .expect("no AskUserRequest emitted");
        assert_eq!(q, "Continue?");
        // A plain string is a choice too: a model may send one.
        let yes = UserInputOption {
            label: "yes".into(),
            description: "Go on with the plan.".into(),
        };
        assert_eq!(opts, vec![yes, "no".into()]);

        drop(cmd_tx);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ask_user_ignores_response_with_wrong_id() {
        let sink = Arc::new(TestSink::new());
        let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let cancel = CancellationToken::new();
        let args = serde_json::json!({"question": "Q?", "options": []});

        let sink2 = Arc::clone(&sink);
        let cancel2 = cancel.clone();
        let task = tokio::spawn(async move {
            let mut rx = cmd_rx;
            let mut steers = Vec::new();
            let mut rx = CommandInbox::new(&mut rx, &mut steers);
            handle_ask_user(&*sink2, &mut rx, &cancel2, "call-1", &args).await
        });

        let id = sink
            .wait_for_map(Duration::from_secs(5), |e| match e {
                EngineEvent::AskUserRequest { id, .. } => Some(id.clone()),
                _ => None,
            })
            .await
            .unwrap();

        // Wrong id first — should be ignored.
        cmd_tx
            .send(EngineCommand::AskUserResponse {
                id: "wrong-id".into(),
                answer: "nope".into(),
            })
            .await
            .unwrap();

        // Correct id — should be accepted.
        cmd_tx
            .send(EngineCommand::AskUserResponse {
                id,
                answer: "correct".into(),
            })
            .await
            .unwrap();

        assert_eq!(task.await.unwrap(), Some("correct".to_string()));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ask_user_returns_none_on_interrupt() {
        let sink = Arc::new(TestSink::new());
        let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let cancel = CancellationToken::new();
        let args = serde_json::json!({"question": "Q?", "options": []});

        let sink2 = Arc::clone(&sink);
        let cancel2 = cancel.clone();
        let task = tokio::spawn(async move {
            let mut rx = cmd_rx;
            let mut steers = Vec::new();
            let mut rx = CommandInbox::new(&mut rx, &mut steers);
            handle_ask_user(&*sink2, &mut rx, &cancel2, "call-1", &args).await
        });

        // Wait for the spawned task to reach the command-receive loop
        // (proven by AskUserRequest emission) before sending the signal.
        sink.wait_for(Duration::from_secs(5), |e| {
            matches!(e, EngineEvent::AskUserRequest { .. })
        })
        .await
        .expect("task did not enter select loop");
        cmd_tx.send(EngineCommand::Interrupt).await.unwrap();
        assert_eq!(task.await.unwrap(), None);
        assert!(cancel.is_cancelled(), "interrupt should cancel the token");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ask_user_returns_none_when_channel_closes() {
        let sink = Arc::new(TestSink::new());
        let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let cancel = CancellationToken::new();
        let args = serde_json::json!({"question": "Q?", "options": []});

        let sink2 = Arc::clone(&sink);
        let cancel2 = cancel.clone();
        let task = tokio::spawn(async move {
            let mut rx = cmd_rx;
            let mut steers = Vec::new();
            let mut rx = CommandInbox::new(&mut rx, &mut steers);
            handle_ask_user(&*sink2, &mut rx, &cancel2, "call-1", &args).await
        });

        sink.wait_for(Duration::from_secs(5), |e| {
            matches!(e, EngineEvent::AskUserRequest { .. })
        })
        .await
        .expect("task did not enter select loop");
        drop(cmd_tx);
        assert_eq!(task.await.unwrap(), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ask_user_returns_none_on_cancellation() {
        let sink = Arc::new(TestSink::new());
        let (_cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let cancel = CancellationToken::new();
        let args = serde_json::json!({"question": "Q?", "options": []});

        let sink2 = Arc::clone(&sink);
        let cancel2 = cancel.clone();
        let task = tokio::spawn(async move {
            let mut rx = cmd_rx;
            let mut steers = Vec::new();
            let mut rx = CommandInbox::new(&mut rx, &mut steers);
            handle_ask_user(&*sink2, &mut rx, &cancel2, "call-1", &args).await
        });

        sink.wait_for(Duration::from_secs(5), |e| {
            matches!(e, EngineEvent::AskUserRequest { .. })
        })
        .await
        .expect("task did not enter select loop");
        cancel.cancel();
        assert_eq!(task.await.unwrap(), None);
    }

    // ── request_approval ───────────────────────────────────────────────────

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn request_approval_returns_approve() {
        let sink = Arc::new(TestSink::new());
        let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let cancel = CancellationToken::new();

        let sink2 = Arc::clone(&sink);
        let cancel2 = cancel.clone();
        let task = tokio::spawn(async move {
            let mut rx = cmd_rx;
            let mut steers = Vec::new();
            let mut rx = CommandInbox::new(&mut rx, &mut steers);
            request_approval(
                &*sink2,
                &mut rx,
                &cancel2,
                "call-1",
                "Write",
                "overwrite main.rs",
                None,
                None,
                None,
                ToolEffect::LocalMutation,
                false,
                None,
            )
            .await
        });

        let id = sink
            .wait_for_map(Duration::from_secs(5), |e| match e {
                EngineEvent::ApprovalRequest { id, .. } => Some(id.clone()),
                _ => None,
            })
            .await
            .expect("ApprovalRequest not emitted");

        cmd_tx
            .send(EngineCommand::ApprovalResponse {
                id,
                decision: ApprovalDecision::Approve,
            })
            .await
            .unwrap();

        assert_eq!(task.await.unwrap(), Some(ApprovalDecision::Approve));
    }

    /// Approves and stops the turn the moment it is asked, so the answer
    /// and the cancel are both there when the wait first looks.
    struct ApproveAndStop {
        cmd_tx: mpsc::Sender<EngineCommand>,
        cancel: CancellationToken,
    }

    impl crate::engine::EngineSink for ApproveAndStop {
        fn emit(&self, event: EngineEvent) {
            if let EngineEvent::ApprovalRequest { id, .. } = event {
                self.cmd_tx
                    .try_send(EngineCommand::ApprovalResponse {
                        id,
                        decision: ApprovalDecision::Approve,
                    })
                    .unwrap();
                self.cancel.cancel();
            }
        }
    }

    /// A stop outranks an approval that arrived with it: the tool doesn't
    /// run after the user stopped the turn.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_outranks_an_approval_that_came_with_it() {
        for run in 0..200 {
            let (cmd_tx, mut cmd_rx) = mpsc::channel::<EngineCommand>(8);
            let cancel = CancellationToken::new();
            let sink = ApproveAndStop {
                cmd_tx,
                cancel: cancel.clone(),
            };
            let mut steers = Vec::new();
            let mut rx = CommandInbox::new(&mut cmd_rx, &mut steers);
            let decision = request_approval(
                &sink,
                &mut rx,
                &cancel,
                "call-1",
                "Write",
                "overwrite main.rs",
                None,
                None,
                None,
                ToolEffect::LocalMutation,
                false,
                None,
            )
            .await;
            assert_eq!(decision, None, "run {run}: the approval won over the stop");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn request_approval_returns_reject() {
        let sink = Arc::new(TestSink::new());
        let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let cancel = CancellationToken::new();

        let sink2 = Arc::clone(&sink);
        let cancel2 = cancel.clone();
        let task = tokio::spawn(async move {
            let mut rx = cmd_rx;
            let mut steers = Vec::new();
            let mut rx = CommandInbox::new(&mut rx, &mut steers);
            request_approval(
                &*sink2,
                &mut rx,
                &cancel2,
                "call-1",
                "Bash",
                "rm -rf .",
                None,
                None,
                None,
                ToolEffect::Destructive,
                false,
                None,
            )
            .await
        });

        let id = sink
            .wait_for_map(Duration::from_secs(5), |e| match e {
                EngineEvent::ApprovalRequest { id, .. } => Some(id.clone()),
                _ => None,
            })
            .await
            .unwrap();

        cmd_tx
            .send(EngineCommand::ApprovalResponse {
                id,
                decision: ApprovalDecision::Reject,
            })
            .await
            .unwrap();

        assert_eq!(task.await.unwrap(), Some(ApprovalDecision::Reject));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn request_approval_emits_event_with_tool_name_and_detail() {
        let sink = Arc::new(TestSink::new());
        let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let cancel = CancellationToken::new();

        let sink2 = Arc::clone(&sink);
        let cancel2 = cancel.clone();
        let _task = tokio::spawn(async move {
            let mut rx = cmd_rx;
            let mut steers = Vec::new();
            let mut rx = CommandInbox::new(&mut rx, &mut steers);
            request_approval(
                &*sink2,
                &mut rx,
                &cancel2,
                "call-1",
                "Edit",
                "replace line 42",
                None,
                None,
                None,
                ToolEffect::LocalMutation,
                false,
                None,
            )
            .await
        });

        let (tool, detail) = sink
            .wait_for_map(Duration::from_secs(5), |e| match e {
                EngineEvent::ApprovalRequest {
                    tool_name, detail, ..
                } => Some((tool_name.clone(), detail.clone())),
                _ => None,
            })
            .await
            .expect("no ApprovalRequest emitted");
        assert_eq!(tool, "Edit");
        assert_eq!(detail, "replace line 42");

        drop(cmd_tx);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn request_approval_ignores_response_with_wrong_id() {
        let sink = Arc::new(TestSink::new());
        let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let cancel = CancellationToken::new();

        let sink2 = Arc::clone(&sink);
        let cancel2 = cancel.clone();
        let task = tokio::spawn(async move {
            let mut rx = cmd_rx;
            let mut steers = Vec::new();
            let mut rx = CommandInbox::new(&mut rx, &mut steers);
            request_approval(
                &*sink2,
                &mut rx,
                &cancel2,
                "call-1",
                "Write",
                "detail",
                None,
                None,
                None,
                ToolEffect::LocalMutation,
                false,
                None,
            )
            .await
        });

        let id = sink
            .wait_for_map(Duration::from_secs(5), |e| match e {
                EngineEvent::ApprovalRequest { id, .. } => Some(id.clone()),
                _ => None,
            })
            .await
            .unwrap();

        // Wrong id ignored.
        cmd_tx
            .send(EngineCommand::ApprovalResponse {
                id: "wrong".into(),
                decision: ApprovalDecision::Reject,
            })
            .await
            .unwrap();

        // Correct id accepted.
        cmd_tx
            .send(EngineCommand::ApprovalResponse {
                id,
                decision: ApprovalDecision::Approve,
            })
            .await
            .unwrap();

        assert_eq!(task.await.unwrap(), Some(ApprovalDecision::Approve));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn request_approval_returns_none_on_interrupt() {
        let sink = Arc::new(TestSink::new());
        let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let cancel = CancellationToken::new();

        let sink2 = Arc::clone(&sink);
        let cancel2 = cancel.clone();
        let task = tokio::spawn(async move {
            let mut rx = cmd_rx;
            let mut steers = Vec::new();
            let mut rx = CommandInbox::new(&mut rx, &mut steers);
            request_approval(
                &*sink2,
                &mut rx,
                &cancel2,
                "call-1",
                "Bash",
                "detail",
                None,
                None,
                None,
                ToolEffect::Destructive,
                false,
                None,
            )
            .await
        });

        sink.wait_for(Duration::from_secs(5), |e| {
            matches!(e, EngineEvent::ApprovalRequest { .. })
        })
        .await
        .expect("task did not enter select loop");
        cmd_tx.send(EngineCommand::Interrupt).await.unwrap();
        assert_eq!(task.await.unwrap(), None);
        assert!(cancel.is_cancelled());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn request_approval_returns_none_when_channel_closes() {
        let sink = Arc::new(TestSink::new());
        let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let cancel = CancellationToken::new();

        let sink2 = Arc::clone(&sink);
        let cancel2 = cancel.clone();
        let task = tokio::spawn(async move {
            let mut rx = cmd_rx;
            let mut steers = Vec::new();
            let mut rx = CommandInbox::new(&mut rx, &mut steers);
            request_approval(
                &*sink2,
                &mut rx,
                &cancel2,
                "call-1",
                "Write",
                "detail",
                None,
                None,
                None,
                ToolEffect::LocalMutation,
                false,
                None,
            )
            .await
        });

        sink.wait_for(Duration::from_secs(5), |e| {
            matches!(e, EngineEvent::ApprovalRequest { .. })
        })
        .await
        .expect("task did not enter select loop");
        drop(cmd_tx);
        assert_eq!(task.await.unwrap(), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn request_approval_returns_none_on_cancellation() {
        let sink = Arc::new(TestSink::new());
        let (_cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>(8);
        let cancel = CancellationToken::new();

        let sink2 = Arc::clone(&sink);
        let cancel2 = cancel.clone();
        let task = tokio::spawn(async move {
            let mut rx = cmd_rx;
            let mut steers = Vec::new();
            let mut rx = CommandInbox::new(&mut rx, &mut steers);
            request_approval(
                &*sink2,
                &mut rx,
                &cancel2,
                "call-1",
                "Write",
                "detail",
                None,
                None,
                None,
                ToolEffect::LocalMutation,
                false,
                None,
            )
            .await
        });

        sink.wait_for(Duration::from_secs(5), |e| {
            matches!(e, EngineEvent::ApprovalRequest { .. })
        })
        .await
        .expect("task did not enter select loop");
        cancel.cancel();
        assert_eq!(task.await.unwrap(), None);
    }
}
