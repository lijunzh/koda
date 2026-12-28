//! A thread's engine events made into protocol messages for its clients:
//! [`HostSink`], as Codex's `bespoke_event_handling.rs` makes its core's
//! events into notifications. Also the answers a policy gives in place of
//! a person, and a client's answer read back as an engine command.

use super::*;

/// How long [`HostSink::cut_off`] waits for the cut-off turn to be stored.
pub(super) const CUT_OFF_STORE: std::time::Duration = std::time::Duration::from_secs(2);

/// What kind of server request is open, to read the client's answer.
#[derive(Debug, Clone, Copy)]
pub(super) enum RequestKind {
    Approval,
    Question,
    LoopCap,
    Elicitation,
}

pub(super) struct SinkState {
    pub(super) projector: EventProjector,
    /// The prompt of the turn about to start, with its client id, the
    /// paths it mentioned and the images sent with it.
    pub(super) prompt: Option<Prompt>,
    /// Client ids of steering texts sent and not yet delivered, oldest
    /// first; `None` where the client gave none.
    pub(super) steers: VecDeque<Option<String>>,
    pub(super) kinds: HashMap<RequestId, RequestKind>,
    /// The turn's end, held until the turn has returned, so an error it
    /// returned with goes on `turn/completed`.
    pub(super) pending_end: Option<EngineEvent>,
    /// A context window the server stated mid-turn.
    pub(super) learned_window: Option<usize>,
    /// What the running turn did, for the thread's goal.
    pub(super) goal_turn: crate::goal::TurnActivity,
    /// The goal's budget, watched while the turn spends it.
    pub(super) goal_budget: Option<crate::goal::BudgetWatch>,
    /// MCP servers' requests for input waiting on the client, each with
    /// where its answer goes.
    pub(super) elicitations: HashMap<RequestId, oneshot::Sender<Answer>>,
    /// Sub-agents' approval requests waiting on the client, each with where
    /// its answer goes. Not withdrawn when a turn ends: a background agent
    /// outlives it.
    pub(super) agent_approvals: HashMap<RequestId, oneshot::Sender<Answer>>,
    /// The latest turn as the clients have been told of it, for one that
    /// joins.
    pub(super) live_turn: Option<crate::live_turn::LiveTurn>,
    /// What the thread's turns run with, as last reported.
    pub(super) settings: Option<koda_protocol::thread::ThreadSettings>,
    /// The plan and the turn's diff as last sent, for a client that joins.
    pub(super) last_plan: Option<Outgoing>,
    pub(super) last_diff: Option<Outgoing>,
    /// The background list as last sent, for a client that joins
    /// ([`HostSink::background_changed`]).
    pub(super) last_background: Option<Outgoing>,
    /// Whether a turn is running, by the clients' account of it.
    pub(super) turn_running: bool,
    /// What the thread was last said to be doing.
    pub(super) status: koda_protocol::thread::ThreadStatus,
    /// The thread in one line, for a list.
    pub(super) summary: crate::thread_summary::Summary,
    /// Sub-agents' runs going on, by the key their events come under (the
    /// `InvokeAgent` call's id, or `agent-<id>` for a background agent):
    /// each a turn of the sub-agent's own thread.
    pub(super) children: HashMap<String, ChildRun>,
    /// The thread's task was stopped where it stood and its turn's end
    /// said for it ([`HostSink::cut_off`]): nothing more goes out.
    pub(super) cut: bool,
    /// The turn is going on after the engine ended it ([`HostSink::go_on`]):
    /// the engine's next `TurnStart` is the same turn, not a new one.
    pub(super) going_on: bool,
    /// What the turn had used and how long it had run when it last went on,
    /// which the engine's next account of it leaves out.
    pub(super) used_before: Option<(koda_core::engine::UsageTotals, u64)>,
    /// The turn's use and time as the engine last gave them, with
    /// `used_before` added.
    pub(super) used: Option<(koda_core::engine::UsageTotals, u64)>,
}

/// A sub-agent's run, sent as a turn of its own thread, as a Codex child
/// thread's turn goes out under its own id: its own projector, and its own
/// history so the thread reads back with its turns.
pub(crate) struct ChildRun {
    /// The sub-agent's thread.
    pub(super) thread_id: String,
    pub(super) turn_id: String,
    pub(super) projector: EventProjector,
    /// Shared, so a read can wait for it outside the sink's lock.
    pub(super) history: Option<Arc<crate::history::HistoryWriter>>,
    /// Its turn as the clients have been told of it, for a read of its
    /// thread while it runs ([`HostSink::child_turn`]), as the parent's
    /// own `live_turn` serves a read of an open thread.
    pub(super) live: Option<crate::live_turn::LiveTurn>,
}

/// A turn's prompt, waiting for the turn to start: its text, the client's
/// ids for it, the paths it mentioned and the images sent with it.
pub(super) type Prompt = (Vec<UserInput>, Vec<String>);

/// The thread's [`EngineSink`]: engine events become protocol messages on
/// the client's queue.
pub(crate) struct HostSink {
    pub(super) thread_id: String,
    pub(super) events: mpsc::UnboundedSender<Outgoing>,
    pub(super) open_requests: OpenRequests,
    pub(super) statuses: Statuses,
    /// Where the thread's turns are stored as they are sent, for resuming
    /// it. `None` in tests that need no database.
    pub(super) history: Option<crate::history::HistoryWriter>,
    /// Set under [`ApprovalPolicy::Never`]: where Koda's own answers go.
    pub(super) answers: Option<mpsc::Sender<EngineCommand>>,
    /// Where Koda's notices to the running turn go.
    pub(super) notices: mpsc::Sender<EngineCommand>,
    pub(super) state: Mutex<SinkState>,
}

impl HostSink {
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, SinkState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn begin_turn(&self, prompt: Vec<UserInput>, client_user_message_ids: Vec<String>) {
        let mut state = self.lock();
        state.prompt = Some((prompt, client_user_message_ids));
        state.steers.clear();
    }

    /// A turn is starting: count what it does afresh, and watch `budget`.
    pub(super) fn begin_goal_turn(&self, budget: Option<crate::goal::BudgetWatch>) {
        let mut state = self.lock();
        state.goal_turn = crate::goal::TurnActivity::default();
        state.goal_budget = budget;
    }

    /// What the turn that ended did.
    pub(super) fn take_goal_turn(&self) -> crate::goal::TurnActivity {
        let mut state = self.lock();
        state.goal_budget = None;
        std::mem::take(&mut state.goal_turn)
    }

    /// Send `thread/goal/updated`.
    pub(super) fn goal_updated(&self, turn_id: Option<String>, goal: &koda_core::goal::Goal) {
        self.notify(ServerNotification::ThreadGoalUpdated(
            koda_protocol::goal::ThreadGoalUpdatedNotification {
                thread_id: self.thread_id.clone(),
                turn_id,
                goal: crate::goal::to_wire(goal),
            },
        ));
    }

    /// The thread's task failed (`message` says how): end its running
    /// turn as failed and withdraw what it asked, so its clients aren't
    /// left waiting on a thread that is gone.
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
                        message: format!("Koda's thread stopped on an internal error: {message}"),
                    },
                },
            ));
        }
        self.send(&mut state, out);
    }

    /// The thread's task didn't stop in time and is being stopped where it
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
        let mut out = out;
        out.extend(self.summed_up(&mut self.lock().summary, &out));
        if let Some(history) = &self.history {
            history.record(&out);
            // A turn stored without its end reads as interrupted too, so
            // a store that is slow doesn't hold the thread's close.
            let _ = tokio::time::timeout(CUT_OFF_STORE, history.flush()).await;
        }
        let mut state = self.lock();
        self.publish_now(&mut state, out);
    }

    /// Wait until the turns sent so far are stored.
    pub(super) async fn flush_history(&self) {
        if let Some(history) = &self.history {
            history.flush().await;
        }
    }

    /// The thread's context for `thread/context/read`
    /// ([`crate::events::EventProjector::context`]).
    pub(super) fn context(
        &self,
        measured: Option<koda_protocol::context::ContextBreakdown>,
    ) -> Option<koda_protocol::context::ContextBreakdown> {
        self.lock().projector.context(measured)
    }

    /// The thread's latest turn as its clients have been told of it.
    pub(super) fn live_turn(&self) -> Option<crate::live_turn::LiveTurn> {
        self.lock().live_turn.clone()
    }

    /// Drop the latest turn and its diff, which a rewind has taken out.
    pub(super) fn forget_latest_turn(&self) {
        let mut state = self.lock();
        state.live_turn = None;
        state.last_diff = None;
    }

    /// The window the server stated during the turn, if it did.
    pub(super) fn take_learned_window(&self) -> Option<usize> {
        self.lock().learned_window.take()
    }

    /// Send a notification of the thread's own, in order with its events.
    pub(super) fn notify(&self, notification: ServerNotification) {
        let mut state = self.lock();
        self.send(&mut state, vec![Outgoing::Notification(notification)]);
    }

    pub(super) fn queue_steer(&self, client_user_message_id: Option<String>) {
        self.lock().steers.push_back(client_user_message_id);
    }

    /// The engine ended the turn as completed and the thread has steering
    /// text it accepted and the engine never took: the turn goes on with
    /// it. Its end is dropped unsaid, and the engine's next `TurnStart` and
    /// account of its use belong to the same turn. `false`, changing
    /// nothing, for a turn that ended any other way.
    pub(super) fn go_on(&self) -> bool {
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
    /// the thread when the turn ends gets all of it.
    pub(super) async fn end_turn(&self, error: Option<String>) {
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
            let line = self.summed_up(&mut state.summary, &out);
            out.extend(line);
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
    pub(super) fn answer(&self, id: &RequestId, result: Answer) -> Option<EngineCommand> {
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

    pub(super) fn handle(&self, parent: Option<&str>, event: EngineEvent) {
        let mut state = self.lock();
        // A sub-agent's run with a thread of its own goes out as that
        // thread's turn; only what its parent's view needs stays here.
        let mut event = match parent {
            Some(key) => match self.child_event(&mut state, key, event) {
                Some(event) => event,
                None => return,
            },
            None => event,
        };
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
            (None, EngineEvent::SteerDelivered { inputs }) => {
                let ids = (0..inputs.len())
                    .filter_map(|_| state.steers.pop_front().flatten())
                    .collect();
                state.projector.user_message(inputs.concat(), ids)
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

    /// Send `event` of the sub-agent whose events come under `key` as its
    /// own thread's turn, as Codex sends a child thread's events under
    /// the child's id to its parent's clients. Returns what the parent's
    /// own projector still takes: the sub-agent's start (whose usage its
    /// calls are), its notices (shown on the parent's call), its usage (in
    /// the thread's totals by agent), and all of a sub-agent's events
    /// that have no thread (a review's, a cached answer's).
    fn child_event(
        &self,
        state: &mut SinkState,
        key: &str,
        event: EngineEvent,
    ) -> Option<EngineEvent> {
        match event {
            EngineEvent::SubAgentThread {
                thread_id,
                agent_name: _,
                prompt,
                call_id,
                context_window,
            } => {
                // A blocking agent's turn has its call's id; a background
                // agent's runs outlive the call, so each gets an id.
                let turn_id = call_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                state.projector.agent_thread(key, &thread_id);
                let mut projector = EventProjector::for_sub_agent(&thread_id);
                // Its window, for its thread's token usage.
                projector.project(
                    None,
                    EngineEvent::ContextUsage {
                        used: 0,
                        max: context_window,
                    },
                );
                let mut out = projector.project(
                    None,
                    EngineEvent::TurnStart {
                        turn_id: turn_id.clone(),
                    },
                );
                out.extend(projector.user_message(vec![UserInput::text(prompt)], Vec::new()));
                let mut run = ChildRun {
                    history: self
                        .history
                        .as_ref()
                        .map(|h| Arc::new(h.for_thread(&thread_id))),
                    thread_id: thread_id.clone(),
                    turn_id,
                    projector,
                    live: None,
                };
                // Its clients are the parent's: told before its first message.
                let _ = self.events.send(Outgoing::ChildThread {
                    thread_id,
                    parent_thread_id: self.thread_id.clone(),
                });
                Self::send_child(state, &mut run, out, &self.events);
                state.children.insert(key.to_string(), run);
                None
            }
            EngineEvent::SubAgentEnd { reason } => {
                if let Some(mut run) = state.children.remove(key) {
                    let out = run.projector.project(
                        None,
                        EngineEvent::TurnEnd {
                            turn_id: run.turn_id.clone(),
                            reason,
                        },
                    );
                    Self::send_child(state, &mut run, out, &self.events);
                }
                None
            }
            event @ (EngineEvent::SubAgentStart { .. } | EngineEvent::Info { .. }) => Some(event),
            // What a client sent to its thread (`turn/steer`), as it
            // reaches the sub-agent: a user message of its turn, as one
            // sent to a thread's turn is one of its own.
            EngineEvent::SteerDelivered { inputs } => {
                if let Some(mut run) = state.children.remove(key) {
                    let out = run.projector.user_message(inputs.concat(), Vec::new());
                    Self::send_child(state, &mut run, out, &self.events);
                    state.children.insert(key.to_string(), run);
                }
                None
            }
            EngineEvent::ModelUsage { usage } => {
                if let Some(mut run) = state.children.remove(key) {
                    let out = run.projector.project(
                        None,
                        EngineEvent::ModelUsage {
                            usage: usage.clone(),
                        },
                    );
                    Self::send_child(state, &mut run, out, &self.events);
                    state.children.insert(key.to_string(), run);
                }
                Some(EngineEvent::ModelUsage { usage })
            }
            event => match state.children.remove(key) {
                Some(mut run) => {
                    let out = run.projector.project(None, event);
                    Self::send_child(state, &mut run, out, &self.events);
                    state.children.insert(key.to_string(), run);
                    None
                }
                None => Some(event),
            },
        }
    }

    /// Store `out`, a sub-agent's run's messages, in its thread's history
    /// and put them on the queue. Not through [`Self::send`], which keeps
    /// the parent's turn, plan and diff.
    fn send_child(
        state: &SinkState,
        run: &mut ChildRun,
        out: Vec<Outgoing>,
        events: &mpsc::UnboundedSender<Outgoing>,
    ) {
        if state.cut {
            return;
        }
        if let Some(history) = &run.history {
            history.record(&out);
        }
        for message in out {
            crate::live_turn::LiveTurn::observe(&mut run.live, &message);
            let _ = events.send(message);
        }
    }

    /// The turn of the sub-agent run going on in thread `child`, as its
    /// clients have been told of it, once what the run has sent is stored;
    /// `None` when no run of it goes on here. A read of the sub-agent's
    /// thread lays it over the stored turns, as a read of an open thread
    /// does with the thread's own turn.
    pub(super) async fn child_turn(&self, child: &str) -> Option<crate::live_turn::LiveTurn> {
        let (history, live) = {
            let state = self.lock();
            let run = state.children.values().find(|run| run.thread_id == child)?;
            (run.history.clone(), run.live.clone())
        };
        // Everything in `live` was queued for storing before it was taken.
        if let Some(history) = history {
            history.flush().await;
        }
        live
    }

    /// Send `list`, the thread's background work as it now stands, to its
    /// clients (`thread/backgroundTerminals/changed`), and keep it for a
    /// client that joins. Not stored: it isn't part of a turn.
    pub(crate) fn background_changed(
        &self,
        list: koda_protocol::background::BackgroundTerminalsListResponse,
    ) {
        let mut state = self.lock();
        self.publish(
            &mut state,
            vec![Outgoing::Notification(
                ServerNotification::ThreadBackgroundTerminalsChanged(
                    koda_protocol::background::BackgroundTerminalsChangedNotification {
                        thread_id: self.thread_id.clone(),
                        list,
                    },
                ),
            )],
        );
    }

    /// Tell the thread's clients a background agent's run ended
    /// (`thread/backgroundTerminals/agentEnded`).
    pub(crate) fn agent_ended(&self, ending: koda_core::tools::bg_agents::AgentEnding) {
        use koda_core::tools::bg_agents::AgentState;
        use koda_protocol::background::{BackgroundAgentEndedNotification, BackgroundAgentStatus};
        let status = match ending.state {
            AgentState::Completed => BackgroundAgentStatus::Completed,
            AgentState::Failed => BackgroundAgentStatus::Failed,
            // Never sent running.
            AgentState::Stopped | AgentState::Running => BackgroundAgentStatus::Stopped,
        };
        let mut state = self.lock();
        self.publish(
            &mut state,
            vec![Outgoing::Notification(
                ServerNotification::ThreadBackgroundTerminalsAgentEnded(
                    BackgroundAgentEndedNotification {
                        thread_id: self.thread_id.clone(),
                        agent_id: ending.id,
                        agent_name: ending.agent_name,
                        agent_thread_id: ending.thread_id,
                        status,
                    },
                ),
            )],
        );
    }

    /// Store what `out` adds to the thread's turns, and put it on the
    /// client's queue. Called with the lock held, so messages keep their
    /// order.
    pub(super) fn send(&self, state: &mut SinkState, mut out: Vec<Outgoing>) {
        if state.cut {
            return;
        }
        let line = self.summed_up(&mut state.summary, &out);
        out.extend(line);
        if let Some(history) = &self.history {
            history.record(&out);
        }
        self.publish(state, out);
    }

    /// Keep the thread's line as `out` changes it. The notice of that, if it does.
    fn summed_up(
        &self,
        summary: &mut crate::thread_summary::Summary,
        out: &[Outgoing],
    ) -> Option<Outgoing> {
        let line = summary.observe(&self.thread_id, out);
        self.keep_line(summary, line.is_some());
        line.map(|line| self.line_notice(line))
    }

    /// Store the line if it stays, and show it in lists if it `changed`.
    fn keep_line(&self, summary: &mut crate::thread_summary::Summary, changed: bool) {
        if let Some(history) = &self.history
            && let Some(line) = summary.take_unstored()
        {
            history.keep_line(line);
        }
        if changed {
            let mut open = self.statuses.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(doing) = open.get_mut(&self.thread_id) {
                doing.line = Some(summary.line());
            }
        }
    }

    /// The thread has these turns and none is running: its line is theirs, and
    /// returned. Tell of it if that isn't what was `told`, the line the thread
    /// was stored with; without that, the line so far.
    pub(crate) fn recall(
        &self,
        turns: &[koda_protocol::turn::Turn],
        told: Option<Option<koda_protocol::thread::ThreadSummary>>,
    ) -> Option<koda_protocol::thread::ThreadSummary> {
        let mut state = self.lock();
        if let Some(line) = state.summary.recall(turns, told) {
            self.keep_line(&mut state.summary, true);
            let notice = vec![self.line_notice(line)];
            self.send(&mut state, notice);
        }
        state.summary.line()
    }

    fn line_notice(&self, summary: Option<koda_protocol::thread::ThreadSummary>) -> Outgoing {
        Outgoing::Notification(ServerNotification::ThreadSummaryUpdated(
            koda_protocol::thread::ThreadSummaryUpdatedNotification {
                thread_id: self.thread_id.clone(),
                summary,
            },
        ))
    }

    /// Take note of what `out` says the thread's turn, settings, plan and
    /// diff now are, for a client that joins later, and put it on the
    /// client's queue. For messages already stored.
    pub(super) fn publish(&self, state: &mut SinkState, out: Vec<Outgoing>) {
        if state.cut {
            return;
        }
        self.publish_now(state, out);
    }

    /// [`Self::publish`], for the one sender a cut-off thread still has:
    /// the cut-off itself.
    pub(super) fn publish_now(&self, state: &mut SinkState, out: Vec<Outgoing>) {
        for message in &out {
            crate::live_turn::LiveTurn::observe(&mut state.live_turn, message);
            match message {
                Outgoing::Notification(ServerNotification::ThreadSettingsUpdated(updated)) => {
                    state.settings = Some(updated.thread_settings.clone());
                }
                Outgoing::Notification(ServerNotification::TurnPlanUpdated(_)) => {
                    state.last_plan = Some(message.clone());
                }
                Outgoing::Notification(ServerNotification::TurnDiffUpdated(_)) => {
                    state.last_diff = Some(message.clone());
                }
                Outgoing::Notification(ServerNotification::ThreadBackgroundTerminalsChanged(_)) => {
                    state.last_background = Some(message.clone());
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

    /// What the thread's turns run with from the start.
    pub(super) fn set_settings(&self, settings: koda_protocol::thread::ThreadSettings) {
        self.lock().settings = Some(settings);
    }

    /// What the thread's turns run with now.
    pub(crate) fn settings(&self) -> Option<koda_protocol::thread::ThreadSettings> {
        self.lock().settings.clone()
    }

    /// Answer a join: put `thread`, with its latest turn as it stands, on
    /// the message queue under `token`. With the lock held, so it sits
    /// between the messages it accounts for and the ones that follow.
    pub(super) fn joined(&self, token: u64, mut thread: koda_protocol::thread::Thread) {
        let state = self.lock();
        if state.cut {
            return;
        }
        if let Some(live) = &state.live_turn {
            live.over(&mut thread.turns);
        }
        thread.status = Some(state.status.clone());
        thread.summary = state.summary.line();
        thread.settings = state.settings.clone().map(Box::new);
        // What the joiner wasn't there to hear: the token counts on the
        // latest turn, then the plan and that turn's diff as last sent.
        let mut replay = Vec::new();
        if let Some(turn) = thread.turns.last() {
            replay.push(Outgoing::Notification(
                ServerNotification::ThreadTokenUsageUpdated(
                    koda_protocol::thread::ThreadTokenUsageUpdatedNotification {
                        thread_id: self.thread_id.clone(),
                        turn_id: turn.id.clone(),
                        token_usage: state.projector.token_usage().clone(),
                    },
                ),
            ));
        }
        replay.extend(state.last_plan.clone());
        replay.extend(state.last_diff.clone());
        // What runs in the background, as last sent, or nothing when none
        // has been: a client that joins learns it without waiting for the
        // next change, as Claude Code sends its live set to a host that
        // initializes again. The next change follows it in order.
        replay.push(state.last_background.clone().unwrap_or_else(|| {
            Outgoing::Notification(ServerNotification::ThreadBackgroundTerminalsChanged(
                koda_protocol::background::BackgroundTerminalsChangedNotification {
                    thread_id: self.thread_id.clone(),
                    list: Default::default(),
                },
            ))
        }));
        let _ = self.events.send(Outgoing::Joined {
            token,
            thread: Box::new(thread),
            replay,
        });
    }

    /// Put `out` on the client's queue, keeping the open-request tables in
    /// step.
    pub(super) fn deliver(&self, state: &mut SinkState, out: Vec<Outgoing>) {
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
                        .insert(request.id().clone(), self.thread_id.clone());
                }
                Outgoing::Notification(ServerNotification::ServerRequestResolved(resolved)) => {
                    state.kinds.remove(&resolved.request_id);
                    self.open_requests
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(&resolved.request_id);
                }
                Outgoing::Notification(_)
                | Outgoing::Joined { .. }
                | Outgoing::ChildThread { .. } => {}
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

    /// What the thread is doing now: a turn running, or an answer waited
    /// on (a background agent may ask with no turn running).
    pub(super) fn status(state: &SinkState) -> koda_protocol::thread::ThreadStatus {
        use koda_protocol::thread::{ThreadActiveFlag, ThreadStatus};
        let waits = |on: fn(&RequestKind) -> bool| state.kinds.values().any(on);
        let mut active_flags = Vec::new();
        if waits(|kind| !matches!(kind, RequestKind::Question)) {
            active_flags.push(ThreadActiveFlag::WaitingOnApproval);
        }
        if waits(|kind| matches!(kind, RequestKind::Question)) {
            active_flags.push(ThreadActiveFlag::WaitingOnUserInput);
        }
        if state.turn_running || !active_flags.is_empty() {
            ThreadStatus::Active { active_flags }
        } else {
            ThreadStatus::Idle
        }
    }

    /// Send `thread/status/changed` if what the thread is doing changed,
    /// after the messages that changed it, as Codex sends a thread's.
    pub(super) fn say_status(&self, state: &mut SinkState) {
        let status = Self::status(state);
        if status == state.status {
            return;
        }
        state.status = status.clone();
        self.statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                self.thread_id.clone(),
                Doing {
                    status: status.clone(),
                    line: Some(state.summary.line()),
                },
            );
        let _ = self.events.send(Outgoing::Notification(
            ServerNotification::ThreadStatusChanged(
                koda_protocol::thread::ThreadStatusChangedNotification {
                    thread_id: self.thread_id.clone(),
                    status,
                },
            ),
        ));
    }
}

impl HostSink {
    /// `serverRequest/resolved` for one of the host's own requests.
    pub(super) fn resolved_notice(&self, id: &RequestId) -> Outgoing {
        Outgoing::Notification(ServerNotification::ServerRequestResolved(
            koda_protocol::server::ServerRequestResolvedNotification {
                thread_id: self.thread_id.clone(),
                request_id: id.clone(),
            },
        ))
    }

    /// Ask the client for an MCP server's request for input. `None` when
    /// nobody is there to ask (`koda exec`), which declines it.
    pub(super) fn elicit(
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
            thread_id: self.thread_id.clone(),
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
    pub(super) fn ask_for_agent(
        &self,
        request: koda_core::approval_flow::AgentApproval,
    ) -> Result<ApprovalDecision, (RequestId, oneshot::Receiver<Answer>)> {
        // The call's item says what it asked to do, as the main agent's does
        // when it asks. The item is the sub-agent's own thread's, in its
        // run's projector; one with no thread of its own (a review's) is
        // the parent's.
        {
            let mut state = self.lock();
            let state = &mut *state;
            let projectors = std::iter::once(&mut state.projector)
                .chain(state.children.values_mut().map(|run| &mut run.projector));
            for projector in projectors {
                projector.note_detail(
                    &request.tool_call_id,
                    request.detail.clone(),
                    request.preview.as_ref(),
                );
            }
        }
        if self.answers.is_some() {
            let event = EngineEvent::ApprovalRequest {
                id: String::new(),
                tool_call_id: request.tool_call_id,
                tool_name: request.tool_name,
                detail: request.detail,
                // The policy reads whether it asks to leave the sandbox.
                command: request.command.map(Box::new),
                message: None,
                folders: None,
                mac_apps: None,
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
    pub(super) fn ask_for_network(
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
    pub(super) fn withdraw(&self, id: &RequestId) {
        let mut state = self.lock();
        if state.agent_approvals.remove(id).is_some() {
            state.kinds.remove(id);
            let resolved = self.resolved_notice(id);
            self.send(&mut state, vec![resolved]);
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
pub(super) fn engine_command(kind: RequestKind, id: String, result: Answer) -> EngineCommand {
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
                    item::ApprovalDecision::AcceptForRepository => {
                        ApprovalDecision::ApproveForRepository
                    }
                    item::ApprovalDecision::AcceptAlways => ApprovalDecision::ApproveAlways,
                    item::ApprovalDecision::DeclineAlways => ApprovalDecision::RejectAlways,
                    item::ApprovalDecision::AcceptWithMessage { text, request } => {
                        ApprovalDecision::ApproveMessage { text, request }
                    }
                    item::ApprovalDecision::DeclineWithFeedback { feedback } => {
                        ApprovalDecision::RejectWithFeedback { feedback }
                    }
                    item::ApprovalDecision::Decline => ApprovalDecision::Reject,
                    // Saved by the approver that asked ([`super::asking`]);
                    // the call runs, or not, as the rule says.
                    item::ApprovalDecision::ApplyNetworkPolicyAmendment {
                        network_policy_amendment,
                    } => match network_policy_amendment.action {
                        item::NetworkPolicyRuleAction::Allow => ApprovalDecision::ApproveForSession,
                        item::NetworkPolicyRuleAction::Deny => ApprovalDecision::Reject,
                    },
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
/// outside the sandbox, a page WebFetch asks about, and any
/// command or edit on a machine with no sandbox; answer a question with nothing, go on at the loop cap.
pub(super) fn policy_answer(event: &EngineEvent) -> Option<(String, EngineCommand)> {
    let command = match event {
        EngineEvent::ApprovalRequest {
            id,
            effect,
            tool_name,
            command,
            message,
            ..
        } => {
            let decision = if message.is_some() {
                ApprovalDecision::RejectAuto {
                    reason: "only the user can send this message, and nobody is here to say yes. \
                             Do without it, and say what you would have sent."
                        .into(),
                }
            } else if command.as_ref().is_some_and(|c| c.outside_sandbox) {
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
                         rest of this thread, or ask the operator to re-run \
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
                // An address the model wrote asks: it can carry what the
                // model read to any host. The proxy refuses a host off its
                // list here, and WebFetch is refused the same way.
                ApprovalDecision::RejectAuto {
                    reason: "WebFetch auto-rejected: a page that is neither on a documentation \
                             site, nor a link WebSearch returned, nor typed by the user \
                             needs a person's yes, and headless mode has none. Do \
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
                         none. Read and report instead, or tell the operator to {} or run \
                         interactively.",
                        koda_core::sandbox::remedy()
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
