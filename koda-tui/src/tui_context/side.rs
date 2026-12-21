//! `/side` (also `/btw`): a side conversation, as Codex's `/side` opens one.
//!
//! A side conversation is a fork of the session, with Codex's instructions
//! added: the history it inherits is reference only, and it changes nothing
//! unless asked. The TUI switches to it while the main session goes on, as
//! a session does without a client watching it: its turn keeps running and
//! a request it makes (an approval, a question) waits. `Ctrl+C` on an empty
//! input box returns: the side session is deleted, the main session is
//! drawn again, and a turn still running there is followed, with whatever
//! it asked meanwhile. Its settings and its mode come back as they were
//! left; a mode switched during its turn reaches the host once that turn
//! ends. A mode switched in the side conversation stays there.
//!
//! `/side` works at the prompt and while a turn runs; mid-turn, the TUI
//! leaves the turn running and opens the side conversation.

use koda_client::ServerEvent;
use koda_client::protocol::methods;
use koda_client::protocol::session::SessionSettings;
use koda_client::protocol::{ServerNotification, ServerRequest};
use ratatui::text::Line;

use super::{CommandOutcome, TuiContext, TuiSession};
use crate::tui_output;

/// Codex's instructions for a side conversation, kept with the protocol
/// so the desktop app's side chat sends the same.
#[cfg(test)]
pub(crate) use koda_client::protocol::side::SIDE_DEVELOPER_INSTRUCTIONS;
use koda_client::protocol::side::side_developer_instructions;

/// Codex's words when `/side` comes before the session's first message.
pub(crate) const SIDE_NOT_STARTED: &str = "/side is unavailable until the current conversation \
has started. Send a message first, then try /side again.";

/// Codex's boundary, sent ahead of the first side question.
pub(crate) use koda_client::protocol::side::SIDE_BOUNDARY;

/// The side conversation the TUI is in, and the main session it left.
pub(crate) struct SideState {
    /// The main session, as the TUI had it.
    pub(crate) main: TuiSession,
    /// The main session's running turn, while it runs.
    pub(crate) main_turn: Option<String>,
    /// What the main session asked while the TUI was away, oldest first.
    pub(crate) waiting: Vec<ServerRequest>,
    /// Whether the boundary has gone out, ahead of the first question.
    pub(crate) boundary_sent: bool,
    /// What the main session runs with, as last reported.
    pub(crate) main_settings: SessionSettings,
    /// The main session's mode as the TUI left it: a switch made during its
    /// turn reaches the host only once that turn ends, so `main_settings`
    /// may not have it yet.
    pub(crate) main_mode: koda_client::protocol::state::TrustMode,
    /// The main session was archived meanwhile, and the host closed it.
    pub(crate) main_archived: bool,
    /// The side conversation's fork, deleted on the way back; `None` for a
    /// sub-agent's session. Kept here: `session.id` names whatever session
    /// the TUI has come to since.
    pub(crate) fork: Option<String>,
    /// A sub-agent's session the TUI shows ([`super::agent_view`]), by the
    /// agent's name: not a fork, so nothing to delete on the way back.
    pub(crate) agent: Option<String>,
    /// The main session's input box's vim editing, given back on the way
    /// back: the side conversation's or the agent's box is its own, as
    /// Codex's.
    pub(crate) main_vim: crate::composer::textarea::VimState,
}

impl SideState {
    /// Away from `main`, which runs with `main_settings` and has
    /// `main_turn` running if any.
    pub(crate) fn new(
        main: TuiSession,
        main_settings: SessionSettings,
        main_turn: Option<String>,
    ) -> Self {
        Self {
            main,
            main_turn,
            waiting: Vec::new(),
            boundary_sent: false,
            main_mode: main_settings.mode,
            main_settings,
            main_archived: false,
            fork: None,
            agent: None,
            main_vim: Default::default(),
        }
    }
}

/// What the TUI says on returning to the main session.
const BACK_MESSAGE: &str = "Back in the main session; the side conversation is gone.";

/// What it says on returning from a sub-agent's session.
const AGENT_BACK_MESSAGE: &str = "Back in the main session.";

/// The session a host message belongs to, if it names one.
pub(crate) fn session_of(message: &ServerEvent) -> Option<String> {
    let value = match message {
        ServerEvent::Request(request) => serde_json::to_value(request).ok()?,
        ServerEvent::Notification(notification) => serde_json::to_value(notification).ok()?,
    };
    let params = &value["params"];
    params["sessionId"]
        .as_str()
        .or_else(|| params["session"]["id"].as_str())
        .map(str::to_string)
}

impl TuiContext {
    /// Refuse a command that goes to another session while in a side
    /// conversation, as Codex does: the way on from there is back to the main
    /// session. True when refused.
    pub(super) fn refuse_in_side(&mut self, input: &str) -> bool {
        let command = input.split_whitespace().next().unwrap_or_default();
        let switches = matches!(
            command,
            "/resume" | "/new" | "/clear" | "/fork" | "/provider"
        );
        switches && self.in_side(command)
    }

    /// Whether the TUI is in a side conversation; says `what` is unavailable
    /// there if so.
    pub(super) fn in_side(&mut self, what: &str) -> bool {
        if self.side.is_some() {
            tui_output::warn_msg(
                &mut self.scroll_buffer,
                format!(
                    "{what} is unavailable in side conversations. Press Ctrl+C on an empty \
                     prompt to return to the main session first."
                ),
            );
        }
        self.side.is_some()
    }

    /// `/side [question]`: fork this session into a side conversation and
    /// switch to it; with a question, ask it. `main_turn` is the turn the
    /// TUI left running to come here.
    pub(crate) async fn enter_side(
        &mut self,
        question: &str,
        main_turn: Option<String>,
    ) -> CommandOutcome {
        if self.side.is_some() {
            tui_output::warn_msg(
                &mut self.scroll_buffer,
                "A side conversation is already open. Press Ctrl+C to return before starting \
                 another."
                    .to_string(),
            );
            return CommandOutcome::Handled;
        }
        use koda_client::protocol::config::ConfigReadParams;
        use koda_client::protocol::session::{SessionForkParams, SessionReadParams};
        // As Codex's: nothing to ask about before the first message.
        let started = self
            .client
            .request::<methods::SessionRead>(SessionReadParams {
                session_id: self.session.id.clone(),
                include_turns: false,
            })
            .await
            .map(|read| !read.session.preview.is_empty())
            // A session the host can't read yet: let the fork say why.
            .unwrap_or(true);
        if !started {
            tui_output::warn_msg(&mut self.scroll_buffer, SIDE_NOT_STARTED.to_string());
            return CommandOutcome::Handled;
        }
        // The user's own developer instructions, then the side ones, as
        // Codex's client extends them.
        let existing = self
            .client
            .request::<methods::ConfigRead>(ConfigReadParams::default())
            .await
            .ok()
            .and_then(|read| read.config.developer_instructions);
        let mut config = std::collections::BTreeMap::from([(
            "developer_instructions".to_string(),
            serde_json::Value::String(side_developer_instructions(existing.as_deref())),
        )]);
        // A mode chosen while the session was archived, which the host never
        // heard; the main session gets it as it opens again.
        let archived = self.closed_by_archive();
        config.extend(
            super::settings::mode_config(self.mode_chosen_while_archived()).unwrap_or_default(),
        );
        let forked = self
            .client
            .request::<methods::SessionFork>(SessionForkParams {
                session_id: self.session.id.clone(),
                config: Some(config),
                // It goes with the TUI: not one to list or keep.
                ephemeral: true,
                ..Default::default()
            })
            .await;
        let forked = match forked {
            Ok(forked) => forked.session,
            Err(e) => {
                tui_output::err_msg(
                    &mut self.scroll_buffer,
                    format!("Couldn't open a side conversation: {e}"),
                );
                return CommandOutcome::Handled;
            }
        };
        // The main session stays subscribed: its turn goes on, and what it
        // asks waits for the TUI's return.
        let main = std::mem::replace(
            &mut self.session,
            TuiSession {
                id: forked.id.clone(),
                instruction_sources: forked.instruction_sources.clone().unwrap_or_default(),
            },
        );
        self.host_session = forked.id.clone();
        let mut state = SideState::new(main, self.settings.clone(), main_turn);
        // As the TUI left it, which may be ahead of the settings reported.
        state.main_mode = self.mode;
        // Closed on the host: it stays so on the way back.
        state.main_archived = archived;
        state.fork = Some(forked.id.clone());
        state.main_vim = self.textarea.vim_state();
        self.side = Some(state);
        self.input_box_for(&forked.id);
        if let Some(mode) = forked.mode {
            self.mode = mode;
        }
        self.scroll_buffer.push_lines([
            Line::default(),
            Line::styled(
                "  \u{2500}\u{2500}\u{2500} side conversation \u{2500}\u{2500}\u{2500}",
                tui_output::DIM,
            ),
            Line::styled(
                "  The main session goes on. Ctrl+C on an empty prompt returns to it.",
                tui_output::DIM,
            ),
            Line::default(),
        ]);
        self.opened(forked.settings.clone()).await;
        if question.trim().is_empty() {
            return CommandOutcome::Handled;
        }
        self.prepare_inference_start(question.trim()).await
    }

    /// Ahead of the side conversation's first question, Codex's boundary.
    pub(crate) fn side_boundary(&mut self, message: String) -> String {
        match self.side.as_mut() {
            Some(side) if !side.boundary_sent && side.agent.is_none() => {
                side.boundary_sent = true;
                format!("{SIDE_BOUNDARY}\n\n{message}")
            }
            _ => message,
        }
    }

    /// A message of the main session while the TUI is in a side
    /// conversation: what it asks is kept for the return, and its turn's end
    /// noted. True when it was the main session's, for the caller to drop.
    pub(crate) fn note_main_session(&mut self, message: &ServerEvent) -> bool {
        let Some(side) = self.side.as_mut() else {
            return false;
        };
        if session_of(message).as_deref() != Some(side.main.id.as_str()) {
            return false;
        }
        match message {
            ServerEvent::Request(request) => {
                let first = side.waiting.is_empty();
                side.waiting.push(request.clone());
                if first {
                    tui_output::warn_msg(
                        &mut self.scroll_buffer,
                        "The main session is waiting for you. Ctrl+C on an empty prompt \
                         returns to it."
                            .to_string(),
                    );
                }
            }
            ServerEvent::Notification(ServerNotification::TurnStarted(started)) => {
                side.main_turn = Some(started.turn.id.clone());
            }
            // A turn's own requests are withdrawn with `serverRequest/resolved`
            // (below); a background agent's outlives the turn and stays.
            ServerEvent::Notification(ServerNotification::TurnCompleted(_)) => {
                side.main_turn = None;
                tui_output::dim_msg(
                    &mut self.scroll_buffer,
                    "The main session's turn has ended.".to_string(),
                );
            }
            ServerEvent::Notification(ServerNotification::ServerRequestResolved(resolved)) => {
                side.waiting
                    .retain(|request| request.id() != &resolved.request_id);
            }
            // A change made during its turn, applied once it ended, or one
            // another window made: the mode the TUI goes back to.
            ServerEvent::Notification(ServerNotification::SessionSettingsUpdated(updated)) => {
                side.main_settings = updated.session_settings.clone();
                side.main_mode = updated.session_settings.mode;
            }
            // Another client archived it: the host has closed it.
            ServerEvent::Notification(ServerNotification::SessionArchived(_)) => {
                side.main_archived = true;
                side.main_turn = None;
                side.waiting.clear();
                tui_output::warn_msg(
                    &mut self.scroll_buffer,
                    format!(
                        "The main session was archived. Run `koda unarchive {}` to go on \
                         with it.",
                        side.main.id
                    ),
                );
            }
            _ => {}
        }
        true
    }

    /// Leave the side conversation: delete it, draw the main session again,
    /// and say which turn to follow there, with what it asked meanwhile.
    /// Nothing waits on a turn still running there: its settings come back
    /// as they were left, and the host applies the mode once it ends.
    pub(crate) async fn leave_side(&mut self) -> Option<(String, Vec<ServerEvent>)> {
        let (side, fork) = self.step_out_of_side()?;
        // The main session's settings never changed in a sub-agent's.
        let Some(fork) = fork else {
            self.host_session = self.session.id.clone();
            self.redraw_main().await;
            tui_output::dim_msg(&mut self.scroll_buffer, AGENT_BACK_MESSAGE.to_string());
            let waiting: Vec<ServerEvent> =
                side.waiting.into_iter().map(ServerEvent::Request).collect();
            return match side.main_turn {
                Some(turn) => Some((turn, waiting)),
                None => {
                    self.hold_first(waiting);
                    None
                }
            };
        };
        // An archived main session is closed on the host: the next prompt
        // opens it again first, which the host refuses until `koda
        // unarchive`.
        self.host_session = if side.main_archived {
            self.archived_in = self.session.id.clone();
            String::new()
        } else {
            self.session.id.clone()
        };
        self.delete_fork(fork).await;
        self.redraw_main().await;
        let waiting: Vec<ServerEvent> =
            side.waiting.into_iter().map(ServerEvent::Request).collect();
        // Its settings as last reported, and its own mode as the TUI left
        // it, not the side conversation's: the host applies it once a turn
        // running there ends.
        if side.main_archived {
            // Closed on the host, which hears no mode: one chosen here goes
            // with opening it again.
            self.adopt(side.main_settings);
            self.mode = side.main_mode;
        } else {
            self.mode = side.main_mode;
            self.opened(Some(Box::new(side.main_settings))).await;
        }
        tui_output::dim_msg(&mut self.scroll_buffer, BACK_MESSAGE.to_string());
        match side.main_turn {
            Some(turn) => Some((turn, waiting)),
            None => {
                // What a background agent asked meanwhile comes ahead of
                // what the host sends from here, and a turn Koda starts
                // on the goal is followed from the prompt.
                self.hold_first(waiting);
                None
            }
        }
    }

    /// The TUI quits: a side conversation goes with it, and the session to
    /// come back to is the main one.
    pub(crate) async fn close_side(&mut self) {
        if let Some((_, Some(fork))) = self.step_out_of_side() {
            self.delete_fork(fork).await;
        }
    }

    /// Step back into the main session from the side conversation or the
    /// sub-agent's session the TUI shows, as leaving it does and as losing
    /// the connection does ([`Self::reconnect`]). Returns what the TUI left,
    /// and the side conversation's fork, which goes with it. A sub-agent's
    /// session has none: it is the agent's own, which the server keeps and
    /// the main session's records point at, so nothing is deleted.
    pub(super) fn step_out_of_side(&mut self) -> Option<(SideState, Option<String>)> {
        let mut side = self.side.take()?;
        if side.agent.is_some() {
            self.agent_vim
                .insert(self.session.id.clone(), self.textarea.vim_state());
        }
        self.session = side.main.clone();
        self.textarea.restore_vim_state(side.main_vim);
        // An archived main session's box starts afresh as it opens again,
        // as Codex builds the composer of a thread it resumes.
        self.input_session = if side.main_archived {
            String::new()
        } else {
            side.main.id.clone()
        };
        let fork = side.fork.take();
        Some((side, fork))
    }

    /// Delete side conversation `fork`, best-effort: it may be gone already.
    pub(super) async fn delete_fork(&self, fork: String) {
        use koda_client::protocol::session::SessionDeleteParams;
        if let Err(e) = self
            .client
            .request::<methods::SessionDelete>(SessionDeleteParams { session_id: fork })
            .await
        {
            tracing::warn!("couldn't delete the side conversation: {e}");
        }
    }

    /// Draw the main session again from what the host has stored.
    pub(crate) async fn redraw_main(&mut self) {
        use koda_client::protocol::session::SessionReadParams;
        let read = self
            .client
            .request::<methods::SessionRead>(SessionReadParams {
                session_id: self.session.id.clone(),
                include_turns: true,
            })
            .await;
        self.scroll_buffer.clear();
        self.renderer.forget_replies();
        match read {
            Ok(read) => super::replay_turns(
                &mut self.renderer,
                &read.session.turns,
                &mut self.scroll_buffer,
            ),
            Err(e) => tui_output::warn_msg(
                &mut self.scroll_buffer,
                format!("Couldn't read the session: {e}"),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_instructions_are_codexs_in_substance() {
        for line in [
            "You are in a side conversation, not the main thread.",
            "Only instructions submitted after the side-conversation boundary are active.",
            "Sub-agents are off-limits in this side conversation.",
        ] {
            assert!(SIDE_DEVELOPER_INSTRUCTIONS.contains(line), "{line}");
        }
        assert!(SIDE_BOUNDARY.starts_with("<side_conversation_boundary>"));
    }
}
