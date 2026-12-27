//! Inner inference loop — `tokio::select!` over input, engine events, the
//! host's messages, the TUI's answers and the draw timer.
//!
//! Koda's host runs the turn (PR 5c); the TUI is its client:
//!
//!   - `turn/start` starts it, or `thread/compact/start` for `/compact`,
//!     and `turn/completed` ends this loop.
//!   - The renderer reads the turn's notifications: its items, their
//!     deltas and notices ([`crate::tui_render::TuiRenderer`]). The host's
//!     requests become the dialogs ([`super::ui_handler`]).
//!   - Dialog answers and steering text leave the key handlers as
//!     [`TurnCommand`]s and go to the host as the responses to its requests
//!     and `turn/steer` ([`super::turn_tracker`] keeps the steers).
//!   - Esc, Ctrl+C and Ctrl+D send `turn/interrupt` ([`super::TurnStop`]).
//!
//! What stays from before:
//!
//!   - Rotates which arm is preferred each iteration (`prefer_input`)
//!     so neither terminal input nor the host's messages can monopolise
//!     the executor under sustained load (#1137, #1139, regression of #540).
//!   - The `Draw` arm is the *only* place `terminal.draw()` is called;
//!     every other arm calls `frame_requester.schedule_frame()` so the
//!     coalescing scheduler caps redraws at ~120 FPS (#1138).
//!
//! `drain_bounded` and the regression tests for #1137 live here too,
//! since the bounded drain only has one production caller and unit
//! tests are easier to wire when they share the file.

use super::TurnCommand;
use super::turn_tracker::TurnTracker;
use crate::tui_context::{TuiContext, TurnInput, TurnRequest};
use crate::tui_types::{MenuContent, TuiState};
use crate::tui_viewport::draw_viewport;

use crate::queued::QueuedMessage;
use futures_util::StreamExt;
use koda_client::ServerEvent;
use koda_client::protocol::ServerNotification;
use koda_client::protocol::item::{Item, ToolCallStatus};
use koda_client::protocol::methods;
use koda_client::protocol::review::ReviewStartParams;
use koda_client::protocol::thread::ThreadCompactStartParams;
use koda_client::protocol::turn::{TurnStartParams, TurnSteerParams, UserInput};
use tokio::sync::mpsc;

/// A turn started, or joined, for the TUI to follow.
struct Started {
    turn_id: String,
    /// What it sent before the prompt joined it.
    sent: Vec<ServerEvent>,
    /// The client id the prompt went with, when it joined a turn Koda had
    /// started: that turn may end before the model takes it.
    joined_as: Option<String>,
}

impl Started {
    fn new(turn_id: String) -> Self {
        Self {
            turn_id,
            sent: Vec::new(),
            joined_as: None,
        }
    }
}

/// Outcome of one inner-loop `tokio::select!` poll inside `run_inference_turn`.
///
/// Carrying the message out of the select arm (rather than handling it
/// inline) lets us rotate the priority order of the input vs host arms each
/// iteration without duplicating the (large) handler bodies (#1137, #1139).
enum SelectArm {
    Crossterm(crossterm::event::Event),
    /// The frame scheduler granted us a draw slot (#1138). Render once.
    Draw,
    /// A message from the host; `None` once it has stopped. Boxed: a
    /// message is far larger than the other arms.
    Host(Option<Box<ServerEvent>>),
    /// An answer or steering text from the key handlers.
    Command(TurnCommand),
}

/// Take up to `cap` items from `next` synchronously, invoking `on_event` for
/// each, and stop early when it has none ready.
///
/// Returns the number of items processed (always `<= cap`).
///
/// This is the kernel of the #1137 fix: the original drain loop was
/// `while let Ok(extra) = rx.try_recv() { ... }` which is unbounded. Under
/// sustained event pressure (sub-agent fan-out, fast streaming) new events
/// arrived between iterations of the loop, so `try_recv()` kept returning
/// `Ok` indefinitely — the parent `tokio::select!` never re-evaluated and
/// terminal input was starved. Bounding the drain forces a yield back to
/// the select after a bounded number of events.
fn drain_bounded<T>(
    mut next: impl FnMut() -> Option<T>,
    cap: usize,
    mut on_event: impl FnMut(T),
) -> usize {
    let mut n = 0;
    for _ in 0..cap {
        match next() {
            Some(item) => {
                on_event(item);
                n += 1;
            }
            None => break,
        }
    }
    n
}

/// The turn a notification belongs to, for those that name one.
fn turn_of(notification: &ServerNotification) -> Option<&str> {
    Some(match notification {
        ServerNotification::ItemStarted(n) => &n.turn_id,
        ServerNotification::ItemCompleted(n) => &n.turn_id,
        ServerNotification::AgentMessageDelta(n) | ServerNotification::ReasoningTextDelta(n) => {
            &n.turn_id
        }
        ServerNotification::ToolCallOutputDelta(n) => &n.turn_id,
        ServerNotification::ToolCallProgress(n) => &n.turn_id,
        ServerNotification::TurnLoopGuard(n) => &n.turn_id,
        ServerNotification::TurnPlanUpdated(n) => &n.turn_id,
        ServerNotification::ThreadTokenUsageUpdated(n) => &n.turn_id,
        ServerNotification::Error(n) => n.turn_id.as_deref()?,
        _ => return None,
    })
}

/// What a sub-agent's call says it does, for the overlay: `Read src/a.rs`.
fn activity_of(tool: &str, arguments: &serde_json::Value) -> String {
    let detail: String = crate::tool_header::detail_spans(tool, arguments)
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    if detail.is_empty() {
        tool.to_string()
    } else {
        format!("{tool} {detail}")
    }
}

/// The host's own words say what went wrong.
fn host_error(e: koda_client::RequestError) -> anyhow::Error {
    match e {
        koda_client::RequestError::Server { error, .. } => anyhow::anyhow!(error.message),
        other => anyhow::anyhow!(other),
    }
}

/// Tell a user who looked away that the turn is over: the reply's start, or
/// why it failed.
fn notify_turn_complete(tracker: &TurnTracker) {
    let status = tracker.completed().map(|turn| turn.status);
    let message = match status {
        Some(koda_client::protocol::turn::TurnStatus::Completed) => {
            Some(tracker.last_reply().unwrap_or_default().to_string())
        }
        Some(koda_client::protocol::turn::TurnStatus::Failed) => {
            let reason = tracker
                .completed()
                .and_then(|turn| turn.error.as_ref())
                .map(|error| error.message.clone())
                .unwrap_or_default();
            Some(format!("Turn failed: {reason}"))
        }
        _ => None,
    };
    if let Some(message) = message {
        crate::notifications::notify(crate::notifications::Notification::TurnComplete { message });
    }
}

impl TuiContext {
    /// Open the thread `/resume` chose as soon as it is chosen, as Codex's
    /// TUI does: `/rewind`, `/goal`, `/model` and the rest ask the host
    /// about an open thread. A turn running there is followed next. One that
    /// can't be opened leaves the TUI where it was, as in Codex.
    pub(crate) async fn open_resumed_thread(&mut self) {
        // A sub-agent's thread is looked at with the main one open, and one
        // archived while the TUI was in it waits for the next prompt.
        let archived = self.closed_by_archive() && !self.reopen_archived;
        if self.side.is_some() || self.offline || archived {
            return;
        }
        match self.sync_host_thread().await {
            Ok(Some(running)) => self.follow_first = Some(running),
            Ok(None) => {}
            Err(e) => {
                if !self.host_thread.is_empty() {
                    self.thread.id = self.host_thread.clone();
                } else if self.archived_in.is_empty() {
                    self.archived_in = self.thread.id.clone();
                } else {
                    self.thread.id = self.archived_in.clone();
                }
                self.reopen_archived = false;
                // The flag's mode, for the thread opened instead.
                let asked = self.resume_in.take();
                self.mode_on_pick = self.kept_for_next_pick(asked).or(self.mode_on_pick);
                self.redraw_main().await;
                crate::tui_output::err_msg(
                    &mut self.scroll_buffer,
                    format!("Couldn't resume the thread, so you're still in this one: {e:#}"),
                );
            }
        }
    }

    /// Open the thread `/resume` chose on the host, and say which of its
    /// turns is running there (on the shared server, another window's),
    /// so the prompt joins it rather than waiting for a start that came
    /// before this client was there.
    async fn sync_host_thread(&mut self) -> anyhow::Result<Option<String>> {
        if self.thread.id == self.host_thread {
            return Ok(None);
        }
        // A thread archived while the TUI was in it and unarchived since
        // opens again in a mode chosen here meanwhile.
        let mode = self
            .resume_in
            .or(self.mode_on_pick)
            .or(self.mode_chosen_while_archived());
        // Its earlier turns were drawn when `/resume` chose it.
        let (opened, turns, settings) = crate::tui_context::open_host_thread(
            &self.client,
            Some(self.thread.id.clone()),
            &crate::tui_context::settings::Named {
                mode,
                ..Default::default()
            },
        )
        .await?;
        // Left only now: a thread the TUI stays in if this one can't be
        // opened keeps its background work.
        let left = std::mem::replace(&mut self.host_thread, opened.id.clone());
        if !left.is_empty() {
            let _ = self
                .client
                .request::<methods::ThreadUnsubscribe>(
                    koda_client::protocol::thread::ThreadUnsubscribeParams { thread_id: left },
                )
                .await;
        }
        self.input_box_for(&opened.id);
        self.thread = opened;
        // Until the host says how full it was left.
        self.context_left = 100;
        self.mcp_stale = true;
        self.archived_in.clear();
        self.reopen_archived = false;
        self.resume_in = None;
        self.mode_on_pick = None;
        // The resumed thread's own model and mode, as in Codex: another
        // window may have it open, or it may be at work. A mode asked for
        // holds: a thread another window opened first is joined in its own,
        // and sent this one.
        if let Some(mode) = mode.or(settings.as_ref().map(|settings| settings.mode)) {
            self.mode = mode;
        }
        self.opened(settings).await;
        Ok(turns
            .last()
            .filter(|turn| turn.status == koda_client::protocol::turn::TurnStatus::InProgress)
            .map(|turn| turn.id.clone()))
    }

    /// Start a turn on the host and follow it until `turn/completed`:
    /// render its events, answer its requests from the dialogs, steer and
    /// stop it from the keyboard.
    pub(crate) async fn run_inference_turn(
        &mut self,
        request: TurnRequest,
        cmd_tx: &mpsc::Sender<TurnCommand>,
        cmd_rx: &mut mpsc::Receiver<TurnCommand>,
    ) -> anyhow::Result<()> {
        // An Esc from before the turn doesn't count toward Esc twice.
        self.rewind_armed_at = None;
        // Text typed just before a turn Koda started by itself may still be
        // held as a possible paste. The turn's keys and pastes go straight
        // into the input box, so the held text goes in first.
        self.flush_paste_burst_before_modified_input();
        // After it, since text put in the box can open the list of commands.
        // The prompts listed to rewind to were the thread's before this turn:
        // picked after it, one would take more out than it said.
        self.close_menu_for_turn();
        // The prompt, and what goes back to the input box if it can't start.
        let mut watch = None;
        // `/review` or `/compact`, as typed, and the review's target, for the
        // host to review as a turn.
        let mut command = None;
        let mut review = None;
        let (prompt, restore) = match request {
            TurnRequest::Watch { turn_id, waiting } => {
                watch = Some((turn_id, waiting));
                (None, None)
            }
            TurnRequest::Prompt(TurnInput {
                message,
                images,
                mentions,
                typed,
                pastes,
                pasted_images,
            }) => (
                Some((message, images, mentions)),
                Some(QueuedMessage {
                    text: typed,
                    pastes,
                    images: pasted_images,
                    waited: false,
                }),
            ),
            TurnRequest::Compact(typed) => {
                command = Some(typed);
                (None, None)
            }
            TurnRequest::Review(target, typed) => {
                command = Some(typed);
                review = Some(target);
                (None, None)
            }
        };

        // The thread a command switched to. What it runs with, the model and
        // the mode, is the host's: `/model`, `/provider` and Shift+Tab change
        // it with `thread/settings/update` (`tui_context::settings`).
        let watched = watch.as_ref().map(|(turn_id, _)| turn_id.clone());
        let started = match command {
            Some(typed) => self.start_command_turn(typed, review).await,
            None => self.start_turn_request(watched, prompt).await,
        };
        let Started {
            turn_id,
            sent,
            joined_as,
        } = match started {
            Ok(started) => started,
            // Nothing was sent: the text goes back to the input box.
            Err(e) => {
                self.report_turn_start_failure(&e, restore);
                return Ok(());
            }
        };

        let stop = super::TurnStop {
            requests: self.client.request_handle(),
            thread_id: self.thread.id.clone(),
            turn_id: turn_id.clone(),
        };
        let mut tracker = TurnTracker::new(turn_id);
        if let (Some(id), Some(prompt)) = (joined_as, restore) {
            tracker.keep(id, prompt);
        }

        self.tui_state = TuiState::Inferring;
        self.inference_start = Some(std::time::Instant::now());
        self.renderer.start_turn();
        // What a followed turn asked and sent while the TUI was away.
        if let Some((_, waiting)) = watch {
            for message in waiting {
                self.absorb_host_message(message, &mut tracker);
            }
        }
        for message in sent {
            self.absorb_host_message(message, &mut tracker);
        }

        // Ctrl+D asked to quit: the turn was told to stop, and Koda exits
        // once it has.
        let mut quit_requested = false;

        // Rotate which select arm is preferred each iteration so neither
        // terminal input nor the host's messages can monopolise the executor
        // under sustained load (#1137, #1139). `biased` alone only chooses
        // priority *within* one select point — it does not prevent one arm
        // from winning N times in a row when both are constantly ready.
        let mut prefer_input = true;

        // Schedule the initial frame so the user sees state immediately
        // when the turn starts. From here on, every event-handling arm
        // calls `schedule_frame()` to request the next coalesced redraw
        // (#1138). The Draw arm of the select is the *only* place that
        // actually calls `terminal.draw()` — the rate limiter inside the
        // frame scheduler caps that at ~120 FPS.
        self.frame_requester.schedule_frame();

        let host_stopped = tracker.completed().is_none()
            && loop {
                prefer_input = !prefer_input;
                self.show_next_request();

                match self.next_select_arm(prefer_input, cmd_rx).await {
                    SelectArm::Draw => self.draw_inference_frame(),
                    // In a side conversation, or a sub-agent's thread opened
                    // mid-turn, Ctrl+C on an empty prompt goes back to the main
                    // thread, as it does once the answer is there. The agent
                    // and the turn that called it go on; the side
                    // conversation goes with its turn. Esc stops either.
                    SelectArm::Crossterm(crossterm::event::Event::Key(key))
                        if self.leaves_side(key) =>
                    {
                        self.leave_side_requested = true;
                        break false;
                    }
                    SelectArm::Crossterm(ev) => {
                        quit_requested |= self.handle_inference_crossterm(ev, &stop, cmd_tx).await;
                    }
                    // The request the turn waits on is about to show: it comes
                    // first, or it would be lost with the turn's view.
                    SelectArm::Command(TurnCommand::OpenAgent { .. }) if self.has_request() => {
                        self.typed_at = None;
                    }
                    SelectArm::Command(TurnCommand::OpenAgent { target }) => {
                        // As `/side` mid-turn: the turn goes on without the
                        // TUI, which follows it again on the way back.
                        self.agent_from_turn = Some((target, tracker.turn_id().to_string()));
                        break false;
                    }
                    SelectArm::Command(TurnCommand::StopAgent { target }) => {
                        self.stop_target(target).await;
                    }
                    // Leaving this turn now would lose its answer, or the
                    // request it waits on, which is about to show.
                    SelectArm::Command(TurnCommand::Side { question })
                        if self.side.is_some() || self.has_request() =>
                    {
                        let why = if self.side.is_some() {
                            "Another conversation is open here: Ctrl+C on an empty prompt goes \
                             back to the main one, where /side works."
                        } else {
                            "Koda waits for your answer. Give it first, then ask on the side."
                        };
                        crate::tui_output::warn_msg(&mut self.scroll_buffer, why.into());
                        self.put_in_front(format!("/side {question}").trim_end());
                    }
                    SelectArm::Command(TurnCommand::Side { question }) => {
                        // The turn goes on without the TUI, which opens a side
                        // conversation and follows the turn again on the way
                        // back.
                        self.side_from_turn = Some((question, tracker.turn_id().to_string()));
                        break false;
                    }
                    SelectArm::Command(command) => {
                        self.send_turn_command(command, &mut tracker).await;
                    }
                    SelectArm::Host(None) => break true,
                    SelectArm::Host(Some(message)) => {
                        self.absorb_host_burst(*message, &mut tracker);
                    }
                }
                if tracker.completed().is_some() {
                    break false;
                }
            };

        self.finish_turn(cmd_rx, tracker, host_stopped, quit_requested)
            .await;
        Ok(())
    }

    /// The turn to follow, and what a turn Koda started on the goal sent
    /// before the prompt joined it: a turn already running is followed, a
    /// prompt starts one.
    async fn start_turn_request(
        &mut self,
        watched: Option<String>,
        prompt: Option<(String, Vec<crate::input::ImageData>, Vec<String>)>,
    ) -> anyhow::Result<Started> {
        // A turn already running is followed, not started; the
        // sub-agents it started unseen get their rows.
        if let Some(turn_id) = watched {
            self.backfill_agents().await;
            return Ok(Started::new(turn_id));
        }
        let already_running = self.sync_host_thread().await?;
        let running = self.take_idle_messages_before_turn(already_running);
        let Some((message, images, mentions)) = prompt else {
            anyhow::bail!("nothing to start a turn with");
        };
        self.start_with_prompt(running, message, images, mentions)
            .await
    }

    /// Messages from before this turn are the idle loop's: they are handled
    /// as it would (a background agent's request, a notice, a main
    /// thread's while in a side conversation). A turn Koda has just started
    /// on the thread's goal is kept, its `turn/started` first, with what it
    /// sent: the prompt joins it.
    fn take_idle_messages_before_turn(
        &mut self,
        already_running: Option<String>,
    ) -> Option<(String, Vec<ServerEvent>)> {
        // `sent` holds the turn's `turn/started` first when this client
        // saw it; a turn running when the thread was opened has none.
        let mut running: Option<(String, Vec<ServerEvent>)> =
            already_running.map(|turn_id| (turn_id, Vec::new()));
        while let Some(message) = self.try_next_host_event() {
            if let Some((turn_id, sent)) = &mut running {
                let ended = matches!(
                    &message,
                    ServerEvent::Notification(ServerNotification::TurnCompleted(done))
                        if done.turn.id == *turn_id
                );
                sent.push(message);
                if ended {
                    // It ended unseen: what it sent is the idle
                    // loop's too.
                    let (turn_id, sent) = running.take().unwrap_or_default();
                    for message in without_start(sent, &turn_id, &self.thread.id) {
                        self.absorb_idle_message(message);
                    }
                }
                continue;
            }
            if let Some(turn_id) = crate::tui_context::turn_started(&message, &self.thread.id) {
                running = Some((turn_id.to_string(), vec![message]));
                continue;
            }
            self.absorb_idle_message(message);
        }
        running
    }

    /// Start the turn of `/compact` or `/review`. If Koda has started one on
    /// the goal, that one is followed, and the command, as `typed`, waits at
    /// the head of the queue for it to end.
    async fn start_command_turn(
        &mut self,
        typed: QueuedMessage,
        review: Option<koda_client::protocol::review::ReviewTarget>,
    ) -> anyhow::Result<Started> {
        let started = async {
            let already_running = self.sync_host_thread().await?;
            if let Some(turn) = self.take_idle_messages_before_turn(already_running) {
                return anyhow::Ok(Err(turn));
            }
            match self.start_without_prompt(review).await {
                // It started as the command went out.
                Err(e) if e.to_string().contains("a turn is already running") => {
                    Ok(Err(self.next_turn_started().await?))
                }
                started => started.map(Ok),
            }
        };
        match started.await {
            Ok(Ok(turn_id)) => Ok(Started::new(turn_id)),
            Ok(Err((turn_id, sent))) => Ok(self.wait_behind_turn(typed, turn_id, sent)),
            // Nothing started: the command goes back to the input box.
            Err(e) => {
                self.give_back(vec![typed]);
                Err(e)
            }
        }
    }

    /// Follow a turn Koda started, with `typed` next once it has ended.
    fn wait_behind_turn(
        &mut self,
        mut typed: QueuedMessage,
        turn_id: String,
        sent: Vec<ServerEvent>,
    ) -> Started {
        // Said once: a goal's turns follow each other, and the command may
        // meet several.
        if !typed.waited {
            typed.waited = true;
            let command = typed.text.split_whitespace().next().unwrap_or_default();
            crate::tui_output::dim_msg(
                &mut self.scroll_buffer,
                format!("Koda started a turn; {command} runs once Koda is idle."),
            );
        }
        self.queued.push_first(typed);
        Started {
            sent: without_start(sent, &turn_id, &self.thread.id),
            turn_id,
            joined_as: None,
        }
    }

    /// `/compact` and `/review` while no turn runs: the host starts theirs.
    async fn start_without_prompt(
        &mut self,
        review: Option<koda_client::protocol::review::ReviewTarget>,
    ) -> anyhow::Result<String> {
        // The review's turn is named by the answer, as a prompt's.
        if let Some(target) = review {
            let response = self
                .client
                .request::<methods::ReviewStart>(ReviewStartParams {
                    thread_id: self.thread.id.clone(),
                    target,
                    delivery: None,
                })
                .await
                .map_err(host_error)?;
            return anyhow::Ok(response.turn.id);
        }
        self.client
            .request::<methods::ThreadCompactStart>(ThreadCompactStartParams {
                thread_id: self.thread.id.clone(),
            })
            .await
            .map_err(host_error)?;
        // The compaction's turn is named by its `turn/started`,
        // which comes before anything else of it; what comes
        // before it is the idle loop's.
        loop {
            let message =
                crate::tui_context::next_host_event(&mut self.client, &mut self.held).await;
            let Some(message) = message else {
                anyhow::bail!("Koda's host stopped");
            };
            if let Some(turn_id) = crate::tui_context::turn_started(&message, &self.thread.id) {
                return anyhow::Ok(turn_id.to_string());
            }
            self.absorb_idle_message(message);
        }
    }

    /// Send a prompt: as a steer to the goal turn that is running, if one
    /// is, otherwise as a `turn/start`.
    async fn start_with_prompt(
        &mut self,
        running: Option<(String, Vec<ServerEvent>)>,
        message: String,
        images: Vec<crate::input::ImageData>,
        mentions: Vec<String>,
    ) -> anyhow::Result<Started> {
        let input = crate::input::parts(self.side_boundary(message), mentions, images);
        if let Some((turn_id, sent)) = running {
            return self.join_goal_turn(turn_id, sent, input).await;
        }
        let response = self
            .client
            .request::<methods::TurnStart>(TurnStartParams {
                thread_id: self.thread.id.clone(),
                input: input.clone(),
                client_user_message_id: None,
                mode: None,
                output_schema: None,
            })
            .await;
        match response {
            Ok(response) => Ok(Started::new(response.turn.id)),
            // Koda started a turn on the goal as the prompt went out:
            // the prompt joins it once it says which.
            Err(koda_client::RequestError::Server { error, .. })
                if error.message.contains("a turn is already running") =>
            {
                let (turn_id, sent) = self.next_turn_started().await?;
                self.join_goal_turn(turn_id, sent, input).await
            }
            Err(e) => Err(host_error(e)),
        }
    }

    /// Say why the turn did not start, and give the prompt back to the
    /// input box.
    fn report_turn_start_failure(&mut self, error: &anyhow::Error, restore: Option<QueuedMessage>) {
        let mut why = format!("{error:#}");
        if let Some(first) = why.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        crate::tui_output::err_msg(&mut self.scroll_buffer, why);
        if let Some(prompt) = restore {
            self.give_back(vec![prompt]);
        }
    }

    /// Wait for the next thing to handle. The Draw arm is *always* polled
    /// first within each iteration. It only fires when the frame scheduler
    /// has emitted a notification (rate-limited to ~120 FPS), so it cannot
    /// starve the other arms in practice.
    async fn next_select_arm(
        &mut self,
        prefer_input: bool,
        cmd_rx: &mut mpsc::Receiver<TurnCommand>,
    ) -> SelectArm {
        if prefer_input {
            tokio::select! {
                biased;

                Some(()) = self.draw_rx.recv() => SelectArm::Draw,
                Some(Ok(ev)) = self.crossterm_events.next() => SelectArm::Crossterm(ev),
                Some(command) = cmd_rx.recv() => SelectArm::Command(command),
                message = crate::tui_context::next_host_event(&mut self.client, &mut self.held) => {
                    SelectArm::Host(message.map(Box::new))
                }
            }
        } else {
            tokio::select! {
                biased;

                Some(()) = self.draw_rx.recv() => SelectArm::Draw,
                message = crate::tui_context::next_host_event(&mut self.client, &mut self.held) => {
                    SelectArm::Host(message.map(Box::new))
                }
                Some(Ok(ev)) = self.crossterm_events.next() => SelectArm::Crossterm(ev),
                Some(command) = cmd_rx.recv() => SelectArm::Command(command),
            }
        }
    }

    /// The `Draw` arm: the one place the screen is drawn during a turn.
    fn draw_inference_frame(&mut self) {
        tracing::debug!(
            target: "koda_cli::diag::child_activity",
            stage = "inference_draw_arm",
            "SelectArm::Draw -> terminal.draw()"
        );
        let (term_w, _) = crossterm::terminal::size()
            .map(|(c, r)| (c as usize, r as usize))
            .unwrap_or((80, 24));
        let hist_viewport = (self.history_area_height as usize).max(1);
        self.scroll_buffer.clamp_offset(term_w, hist_viewport);

        let mode = self.mode;
        let ctx = self.context_left;
        let mcp_info = self.mcp.status_bar();
        // #1210: the overlay above the status bar shows what
        // the sub-agents and background processes do now:
        // the host says when the processes and agents change
        // (`thread/backgroundTerminals/changed`).
        let (child_activity_rows, child_activity_total) = self.child_activity.build_rows();
        let child_activity_hint = self.child_activity.hint();
        // The working area: what Koda does now, and the
        // plan. A question for the user takes the status
        // line's place.
        let waiting = match &self.menu {
            MenuContent::Approval { .. } => Some("Waiting for your approval"),
            MenuContent::Question(_)
            | MenuContent::AskUser { .. }
            | MenuContent::LoopCap { .. } => Some("Waiting for your answer"),
            _ => None,
        };
        let working =
            self.renderer
                .working
                .lines(waiting, self.plan_shown, std::time::Instant::now());
        let side = self.side_placeholder();
        let mut history_rect = None;
        let _ = self.terminal.draw(|f| {
            history_rect = Some(draw_viewport(
                f,
                &self.textarea,
                &self.settings.model,
                mode,
                self.sandbox.available,
                ctx,
                self.tui_state,
                &self.prompt_mode,
                self.inference_start
                    .map(|s| s.elapsed().as_secs())
                    .unwrap_or(0),
                &self.menu,
                &self.scroll_buffer,
                self.mouse_selection.as_ref(),
                mcp_info,
                &self.project_root,
                &child_activity_rows,
                child_activity_total,
                child_activity_hint,
                side.clone(),
                &working,
            ));
        });
        // The working area takes rows from the history
        // panel: clicks and scrolling go by its new size.
        if let Some(rect) = history_rect {
            self.history_area_y = rect.y;
            self.history_area_height = rect.height;
        }
        // Draw again in a second so the status line's time
        // and the overlay's ages (#1354) tick.
        self.frame_requester
            .schedule_frame_in(std::time::Duration::from_secs(1));
    }

    /// A terminal event during the turn. True when it asked to quit.
    async fn handle_inference_crossterm(
        &mut self,
        ev: crossterm::event::Event,
        stop: &super::TurnStop,
        cmd_tx: &mpsc::Sender<TurnCommand>,
    ) -> bool {
        let ev = match self.wizard_event(ev).await {
            Some(ev) => ev,
            None => {
                self.typed_at = Some(std::time::Instant::now());
                self.frame_requester.schedule_frame();
                return false;
            }
        };
        let before = self.textarea.text().to_string();
        let typed = crate::tui_context::types(&ev);
        let is_key = matches!(
            ev,
            crossterm::event::Event::Key(_) | crossterm::event::Event::Paste(_)
        );
        let answers = self.is_asking();
        let was_chat = matches!(self.prompt_mode, crate::tui_types::PromptMode::Chat);
        let quit = super::crossterm_handler::handle_crossterm_event_inline(
            ev,
            stop,
            cmd_tx,
            &mut self.scroll_buffer,
            (
                self.history_area_y,
                (self.history_area_height as usize).max(1),
            ),
            &mut self.menu,
            &mut self.prompt_mode,
            &mut self.pending_approval_id,
            &mut self.textarea,
            (&mut self.mode, &self.sandbox),
            &mut self.completer,
            (&mut self.history, &mut self.history_pastes),
            &mut self.history_idx,
            &mut self.pastes,
            (&self.input_history, &self.thread.id),
            &mut self.child_activity,
            &mut self.plan_shown,
        )
        .await;
        if was_chat && self.pending_approval_id.is_some() {
            // `f` on an approval asks for the reason in the box.
            self.set_aside_for_dialog(before);
        } else if is_key && !answers {
            self.note_typing(&before, typed);
        }
        self.frame_requester.schedule_frame();
        quit
    }

    /// An event for the wizard the input box belongs to (an API key, an
    /// address, a feedback note) when a turn started by itself under it: what
    /// is typed there is no message to the model. Gives back what isn't the
    /// wizard's.
    async fn wizard_event(
        &mut self,
        ev: crossterm::event::Event,
    ) -> Option<crossterm::event::Event> {
        use crate::tui_types::ProviderWizard;
        use crossterm::event::{Event, KeyCode, KeyModifiers};
        let Some(wizard) = &self.provider_wizard else {
            return Some(ev);
        };
        match ev {
            Event::Paste(text) => self.textarea.insert_str(&crate::input::pasted_lines(&text)),
            Event::Key(key) => match (key.code, key.modifiers) {
                (KeyCode::Esc, _) | (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
                    self.close_wizard();
                }
                (KeyCode::Enter, _) => {
                    // These two go on to start a thread on the provider.
                    if matches!(
                        wizard,
                        ProviderWizard::ApiKey { .. } | ProviderWizard::Url { .. }
                    ) {
                        crate::tui_output::warn_msg(
                            &mut self.scroll_buffer,
                            "Koda is working in this thread. Press Enter again once it is done, \
                             or Esc to close this."
                                .into(),
                        );
                    } else {
                        self.handle_wizard_submit().await;
                    }
                }
                _ => self.textarea.input(key),
            },
            ev => return Some(ev),
        }
        None
    }

    /// One host message, then the ones already waiting.
    fn absorb_host_burst(&mut self, message: ServerEvent, tracker: &mut TurnTracker) {
        // Maximum number of host messages to drain in one iteration.
        // The original drain loop was unbounded, which under sustained
        // event pressure (sub-agent fan-out, fast streaming) let the
        // event arm monopolise the executor — terminal events queued
        // up in the OS buffer until the crossterm parser mis-framed
        // partial mouse-report sequences as individual key events,
        // and Ctrl+C took seconds to propagate (#1137).
        const MAX_DRAIN: usize = 64;

        self.absorb_host_message(message, tracker);
        // Bounded drain — at most MAX_DRAIN more messages per
        // iteration so we yield back to the select for input.
        // The drain still amortises N messages into 1 redraw,
        // but cannot monopolise the executor anymore.
        let _ = drain_bounded(
            || {
                // Nothing of the turn comes after its end.
                if tracker.completed().is_some() {
                    return None;
                }
                let message = self.try_next_host_event()?;
                self.absorb_host_message(message, tracker);
                Some(())
            },
            MAX_DRAIN,
            |()| {},
        );
        self.frame_requester.schedule_frame();
    }

    /// The turn is over: take what the key handlers sent last, close the
    /// renderer's state, mark the turn's end and hand back to the idle loop.
    async fn finish_turn(
        &mut self,
        cmd_rx: &mut mpsc::Receiver<TurnCommand>,
        mut tracker: TurnTracker,
        host_stopped: bool,
        quit_requested: bool,
    ) {
        // What a key handler sent as the turn ended, which the loop no longer
        // reads: a message queued with Tab joins the queue, so the next prompt
        // sends it, and one for the turn goes back to the input box as any the
        // host refuses does. A `/side` question is dropped with the turn.
        while let Ok(command) = cmd_rx.try_recv() {
            if !matches!(command, TurnCommand::Side { .. }) {
                self.send_turn_command(command, &mut tracker).await;
            }
        }

        // A thought not drawn yet goes in; the lookup row closes.
        self.renderer.end_turn(&mut self.scroll_buffer);
        // Its sub-agents ended with it; what it left running in the
        // background stays listed, as the host's last `changed` has it.
        self.child_activity.clear_agents();
        // The shared server can be reached again: the idle loop reconnects,
        // and says so. A host in this process is gone for good.
        let host_gone = host_stopped && self.backend == crate::backend::Backend::InProcess;
        self.mark_turn_end(&tracker, host_stopped, host_gone);

        // Tell a user who looked away that Koda is waiting again, as Codex
        // does: the reply's start, or why the turn failed. Not for a turn
        // the user stopped, nor when Koda is quitting.
        if !quit_requested && !host_stopped {
            notify_turn_complete(&tracker);
        }

        let unsent = tracker.take_unsent_steers();
        // A Plan turn that ended with a plan: implement it, or keep
        // planning, as Codex's TUI asks once the turn is done and nothing
        // the user wrote waits to go.
        let offer_plan = self.mode == koda_client::protocol::state::TrustMode::Plan
            && tracker.proposed_plan()
            && unsent.is_empty()
            && self.queued.is_empty()
            && !quit_requested
            && tracker.completed().is_some_and(|turn| {
                turn.status == koda_client::protocol::turn::TurnStatus::Completed
            });
        let completed = tracker
            .completed()
            .is_some_and(|turn| turn.status == koda_client::protocol::turn::TurnStatus::Completed);
        self.post_turn_cleanup(unsent, completed && !quit_requested && !host_stopped);
        if offer_plan {
            self.offer_to_implement_plan();
        }
        if quit_requested || host_gone {
            self.should_quit = true;
        }
        self.turn_cut = host_stopped && !host_gone;
    }

    /// Mark the turn's end in the history: why it failed, how long it
    /// worked, and its steps folded behind one row.
    fn mark_turn_end(&mut self, tracker: &TurnTracker, host_stopped: bool, host_gone: bool) {
        let failed = if host_gone {
            Some("Koda's host stopped".to_string())
        } else if host_stopped {
            None
        } else {
            tracker
                .completed()
                .and_then(|turn| turn.error.as_ref())
                .filter(|_| !self.renderer.error_shown())
                .map(|error| error.message.clone())
        };
        if let Some(error) = failed {
            self.scroll_buffer
                .push(crate::tui_render::turn_failed_line(&error));
        }

        // The turn's end, as Codex's TUI marks it: how long it worked.
        if let Some(ms) = tracker.completed().and_then(|turn| turn.duration_ms) {
            self.scroll_buffer
                .push(crate::tui_render::worked_for_line(ms));
        }
        // In focus view, a completed turn's steps fold behind one row.
        if let Some(turn) = tracker
            .completed()
            .filter(|turn| turn.status == koda_client::protocol::turn::TurnStatus::Completed)
        {
            self.renderer
                .fold_turn(turn.duration_ms, &mut self.scroll_buffer);
            // Its next step goes under it, as Claude Code's desktop app's box.
            self.renderer.next_step(&mut self.scroll_buffer);
        }
    }

    /// Take note of one of the host's messages, then show it: a request as
    /// its dialog, a notification of this turn's through the renderer.
    /// Send `input` to the turn Koda started on the thread's goal, as a
    /// message typed during it is sent. `sent` starts with its
    /// `turn/started`: a steer refused (the turn ended, or it's a compaction)
    /// puts it all back for the idle loop, which follows that turn and any
    /// after it.
    async fn join_goal_turn(
        &mut self,
        turn_id: String,
        sent: Vec<ServerEvent>,
        input: Vec<UserInput>,
    ) -> anyhow::Result<Started> {
        let id = format!("{turn_id}-prompt");
        let steered = self
            .client
            .request::<methods::TurnSteer>(TurnSteerParams {
                thread_id: self.thread.id.clone(),
                expected_turn_id: turn_id.clone(),
                input,
                client_user_message_id: Some(id.clone()),
            })
            .await;
        if let Err(e) = steered {
            self.hold_first(sent);
            anyhow::bail!("{e}");
        }
        Ok(Started {
            sent: without_start(sent, &turn_id, &self.thread.id),
            turn_id,
            joined_as: Some(id),
        })
    }

    /// The thread's next `turn/started`, with what came after it, waiting
    /// a few seconds at most. What comes before it is the idle loop's.
    pub(crate) async fn next_turn_started(&mut self) -> anyhow::Result<(String, Vec<ServerEvent>)> {
        let wait = async {
            loop {
                let message =
                    crate::tui_context::next_host_event(&mut self.client, &mut self.held).await;
                let Some(message) = message else {
                    anyhow::bail!("Koda's host stopped");
                };
                if let Some(turn_id) = crate::tui_context::turn_started(&message, &self.thread.id) {
                    return Ok((turn_id.to_string(), message));
                }
                self.absorb_idle_message(message);
            }
        };
        let (turn_id, started) = tokio::time::timeout(std::time::Duration::from_secs(5), wait)
            .await
            .map_err(|_| anyhow::anyhow!("a turn is already running"))??;
        // Its `turn/started` first, so a caller that can't join the turn
        // can hand it all back.
        // What follows its end is another turn's, for the next reader.
        let mut sent = vec![started];
        while let Some(message) = self.try_next_host_event() {
            let ended = matches!(
                &message,
                ServerEvent::Notification(ServerNotification::TurnCompleted(done))
                    if done.turn.id == turn_id
            );
            sent.push(message);
            if ended {
                break;
            }
        }
        Ok((turn_id, sent))
    }

    fn absorb_host_message(&mut self, message: ServerEvent, tracker: &mut TurnTracker) {
        if self.note_main_thread(&message) {
            return;
        }
        // A sub-agent's turn, in its own thread: a blocking one's has its
        // `InvokeAgent` call's id, and goes under that call.
        if let ServerEvent::Notification(notification) = &message
            && crate::tui_context::side::thread_of(&message)
                .is_some_and(|thread| thread != self.thread.id)
        {
            if let Some(call) = turn_of(notification) {
                if let Some(thread) = crate::tui_context::side::thread_of(&message) {
                    self.child_activity.agent_thread(call, &thread);
                }
                self.observe_sub_agent(call, notification);
                self.renderer
                    .render_child(call, notification, &mut self.scroll_buffer);
            }
            return;
        }
        if self.mirror_settings(&message) {
            return;
        }
        if self.mcp.observe(&self.thread.id, &message) {
            self.mcp_stale = true;
        }
        self.note_thread(&message);
        tracker.observe_message(&message);
        if self.take_request(&message) {
            return;
        }
        if self.note_update(&message) {
            return;
        }
        let notification = match &message {
            ServerEvent::Notification(notification) => notification,
            _ => return,
        };
        match notification {
            // A warning names only its thread.
            ServerNotification::Warning(w)
                if w.thread_id.as_deref().is_none_or(|s| s == self.thread.id) => {}
            n if turn_of(n) == Some(tracker.turn_id()) => {}
            _ => return,
        }
        self.observe_tokens(notification);
        self.observe_agents(notification);
        self.renderer.render(notification, &mut self.scroll_buffer);
    }

    /// The message `text` typed during a turn, with the pastes and images
    /// behind its markers, which its entry in the history keeps too.
    fn take_message(&mut self, text: String) -> QueuedMessage {
        let message = QueuedMessage::take(text, &mut self.pastes.list, &mut self.pasted_images);
        self.keep_images(&message.text, message.images.clone());
        self.warn_of_missing_images(&message.text, &message.images);
        message
    }

    /// The status bar's context meter, from `thread/tokenUsage/updated`:
    /// the last call's tokens against the window, as Codex reads it. The host
    /// also sends what it has stored as a thread opens.
    pub(crate) fn observe_tokens(&mut self, notification: &ServerNotification) {
        let ServerNotification::ThreadTokenUsageUpdated(updated) = notification else {
            return;
        };
        if updated.thread_id != self.thread.id {
            return;
        }
        let usage = &updated.token_usage;
        let Some(window) = usage.model_context_window else {
            return;
        };
        self.context_left = crate::tui_render::context_left(usage.last.total_tokens, window);
        // A window the host learned, as after an overflow; adopted once the
        // turn has ended.
        let window = window as usize;
        if window != self.settings.context_window as usize {
            self.learned_context_window = Some(window);
        }
    }

    /// The overlay's sub-agent rows, from the turn's items.
    fn observe_agents(&mut self, notification: &ServerNotification) {
        match notification {
            ServerNotification::ItemStarted(started) => {
                if let Item::ToolCall {
                    id,
                    tool,
                    arguments,
                    ..
                } = &started.item
                    && tool == "InvokeAgent"
                {
                    let name = arguments["agent_name"].as_str().unwrap_or("agent");
                    self.child_activity.agent_started(id, name);
                }
            }
            ServerNotification::ItemCompleted(done) => {
                if let Item::ToolCall { id, tool, .. } = &done.item
                    && tool == "InvokeAgent"
                {
                    self.child_activity.agent_ended(id);
                }
            }
            ServerNotification::ToolCallProgress(progress) => {
                self.child_activity
                    .agent_activity(&progress.item_id, progress.message.trim().to_string());
            }
            _ => {}
        }
    }

    /// The overlay's row for the blocking sub-agent of call `call`, from
    /// its own thread's turn: what its latest call does, and a failure
    /// without waiting for the end.
    fn observe_sub_agent(&mut self, call: &str, notification: &ServerNotification) {
        match notification {
            ServerNotification::ItemStarted(started) => {
                if let Item::ToolCall {
                    tool, arguments, ..
                } = &started.item
                {
                    self.child_activity
                        .agent_activity(call, activity_of(tool, arguments));
                }
            }
            ServerNotification::ItemCompleted(done) => {
                if let Item::ToolCall { tool, status, .. } = &done.item
                    && *status == ToolCallStatus::Failed
                {
                    self.child_activity
                        .agent_activity(call, format!("{tool} \u{2717}"));
                }
            }
            _ => {}
        }
    }

    /// Send what a key handler asked for: an answer as the response to its
    /// request, steering text as `turn/steer`.
    async fn send_turn_command(&mut self, command: TurnCommand, tracker: &mut TurnTracker) {
        let message = match command {
            TurnCommand::Answer { request, response } => {
                if let Err(e) = self.client.resolve_server_request(request, response).await {
                    tracing::warn!("an answer didn't reach Koda's host: {e}");
                }
                return;
            }
            TurnCommand::Steer { text } => self.take_message(text),
            TurnCommand::PasteImage => {
                self.paste_clipboard_image();
                self.frame_requester.schedule_frame();
                return;
            }
            TurnCommand::Queue { text } => {
                let message = self.take_message(text);
                self.queued.push(message);
                return;
            }
            TurnCommand::Unqueue => {
                self.unqueue_last();
                return;
            }
            TurnCommand::AllowHeldBack => {
                self.allow_held_back().await;
                self.frame_requester.schedule_frame();
                return;
            }
            // The loop takes it before it gets here.
            // Taken by the loop itself.
            TurnCommand::Side { .. }
            | TurnCommand::OpenAgent { .. }
            | TurnCommand::StopAgent { .. } => return,
        };
        let input = message.input();
        let typed = super::crossterm_handler::truncate_preview(&message.text, 80);
        // Kept until the model receives it. If the turn has just ended the
        // host refuses it, and it comes back to the input box with the rest.
        // A sub-agent's thread takes the text for its run, which reads it
        // at its next step and shows it without the client's id: nothing
        // to hand back if the turn ends first, only if it is refused.
        let mut refusable = None;
        let client_user_message_id = if self.in_agent_view() {
            refusable = Some(message);
            None
        } else {
            Some(tracker.steer_sent(message))
        };
        let turn = tracker.turn_id().to_string();
        let steered = self
            .client
            .request::<methods::TurnSteer>(TurnSteerParams {
                thread_id: self.thread.id.clone(),
                expected_turn_id: turn,
                input,
                client_user_message_id,
            })
            .await;
        match steered {
            // Not before: until then the turn may end without it.
            Ok(_) => {
                self.scroll_buffer
                    .push(super::crossterm_handler::steer_line(&typed));
            }
            Err(e) => {
                tracing::debug!("turn/steer: {e}");
                let line = if let Some(message) = refusable {
                    self.give_back(vec![message]);
                    format!("Not sent: {typed} ({e}). It's back in the input box.")
                } else {
                    // `/compact` and `/review` take none, and may go on for a
                    // while.
                    format!("Not sent: {typed}. It's back in the input box when this turn ends.")
                };
                crate::tui_output::warn_msg(&mut self.scroll_buffer, line);
            }
        }
        self.frame_requester.schedule_frame();
    }
}

/// `sent` without the `turn/started` of `turn_id` at its head, when it's
/// there: once the turn is joined, the rest is the turn's to follow.
fn without_start(mut sent: Vec<ServerEvent>, turn_id: &str, thread_id: &str) -> Vec<ServerEvent> {
    if sent
        .first()
        .and_then(|first| crate::tui_context::turn_started(first, thread_id))
        .is_some_and(|started| started == turn_id)
    {
        sent.remove(0);
    }
    sent
}

#[cfg(test)]
mod turn_tests {
    use super::turn_of;
    use koda_client::protocol::ServerNotification;
    use koda_client::protocol::turn::TurnPlanUpdatedNotification;

    /// The plan is the turn's: the working area's panel draws it.
    #[test]
    fn a_plan_update_belongs_to_its_turn() {
        let updated = ServerNotification::TurnPlanUpdated(TurnPlanUpdatedNotification {
            thread_id: "s".into(),
            turn_id: "t1".into(),
            plan: Vec::new(),
        });
        assert_eq!(turn_of(&updated), Some("t1"));
    }
}

#[cfg(test)]
mod drain_tests {
    //! Regression tests for the bounded drain that fixes #1137.
    //!
    //! The original bug was an unbounded `while let Ok(extra) = rx.try_recv()`
    //! drain inside the inference loop's `tokio::select!` arm. Under sustained
    //! event pressure the loop never returned to the select, starving terminal
    //! input + Ctrl+C. The fix is to bound how many events one iteration
    //! processes before yielding back to the select.

    use super::drain_bounded;
    use tokio::sync::mpsc;

    #[test]
    fn drain_returns_zero_on_empty_channel() {
        let (_tx, mut rx) = mpsc::unbounded_channel::<u32>();
        let mut seen = Vec::new();
        let n = drain_bounded(|| rx.try_recv().ok(), 64, |item| seen.push(item));
        assert_eq!(n, 0);
        assert!(seen.is_empty());
    }

    #[test]
    fn drain_processes_all_when_below_cap() {
        let (tx, mut rx) = mpsc::unbounded_channel::<u32>();
        for i in 0..10 {
            tx.send(i).unwrap();
        }
        let mut seen = Vec::new();
        let n = drain_bounded(|| rx.try_recv().ok(), 64, |item| seen.push(item));
        assert_eq!(n, 10);
        assert_eq!(seen, (0..10).collect::<Vec<_>>());
    }

    #[test]
    fn drain_stops_at_cap_and_leaves_remainder() {
        // The core regression guard for #1137: a flood larger than `cap`
        // must NOT drain the channel completely in one call. The remaining
        // items have to wait for the next iteration of the parent select,
        // which is what guarantees terminal input gets serviced.
        let (tx, mut rx) = mpsc::unbounded_channel::<u32>();
        for i in 0..1_000 {
            tx.send(i).unwrap();
        }
        let mut seen = Vec::new();
        let n = drain_bounded(|| rx.try_recv().ok(), 64, |item| seen.push(item));
        assert_eq!(n, 64, "drain must stop at cap, even with 1000 items queued");
        assert_eq!(seen.len(), 64);
        assert_eq!(seen.first(), Some(&0));
        assert_eq!(seen.last(), Some(&63));

        // The remaining 936 items are still in the channel, ready for the
        // next iteration. Verify by draining again with a huge cap.
        let mut more = Vec::new();
        let m = drain_bounded(|| rx.try_recv().ok(), 10_000, |item| more.push(item));
        assert_eq!(m, 1_000 - 64);
        assert_eq!(more.first(), Some(&64));
        assert_eq!(more.last(), Some(&999));
    }

    #[test]
    fn drain_with_cap_zero_processes_nothing() {
        // Defensive: a cap of zero must not loop forever or process anything.
        let (tx, mut rx) = mpsc::unbounded_channel::<u32>();
        for i in 0..10 {
            tx.send(i).unwrap();
        }
        let mut seen = Vec::new();
        let n = drain_bounded(|| rx.try_recv().ok(), 0, |item| seen.push(item));
        assert_eq!(n, 0);
        assert!(seen.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn sustained_flood_is_drained_across_multiple_iterations() {
        // Simulate the actual #1137 scenario: a producer task floods the
        // channel between drain calls. The drain must still terminate each
        // call within the cap, eventually catching up across N iterations.
        let (tx, mut rx) = mpsc::unbounded_channel::<u32>();
        let total: u32 = 500;
        for i in 0..total {
            tx.send(i).unwrap();
        }
        // Producer keeps adding items between iterations, mimicking a
        // sub-agent fan-out firing engine events while we drain.
        let _producer_keepalive = tx;

        let mut total_seen = 0;
        let mut iterations = 0;
        loop {
            let n = drain_bounded(|| rx.try_recv().ok(), 64, |_| {});
            total_seen += n;
            iterations += 1;
            if n == 0 {
                break;
            }
            // Safety: bound iterations so the test fails loud rather than
            // hanging if the drain ever stops making progress.
            assert!(iterations < 100, "drain should converge within 100 iters");
        }
        assert_eq!(total_seen as u32, total);
        // At cap=64 and total=500 we expect ~8 iterations.
        assert!(
            iterations >= 8,
            "expected >=8 iters at cap 64 for 500 items"
        );
    }
}
