//! A sub-agent's session, opened from the panel below the prompt, as
//! Claude Code opens a sub-agent's transcript with Enter on its row
//! ("Open the selected fork's transcript and send it follow-up
//! messages").
//!
//! The TUI switches to the sub-agent's own session as it does to a side
//! conversation ([`super::side`]): its turns are drawn, a turn of its that
//! runs is followed, and the main session goes on meanwhile, what it asks
//! waiting for the return. Unlike a side conversation, nothing is forked or
//! deleted: the session is the sub-agent's, run by the session that
//! started it. What is typed goes to the sub-agent (`turn/steer` to its
//! session), as Lijun chose on 2026-12-04 after Claude Code; Esc while its
//! turn runs stops it, as Esc stops a turn; Ctrl+C on an empty prompt
//! returns. Slash commands wait for the return: they act on the session
//! the TUI works in, which here isn't one Koda runs a turn in.

use koda_client::protocol::methods;
use ratatui::text::Line;

use super::{CommandOutcome, TuiContext, TuiSession};
use crate::child_activity::PanelTarget;
use crate::tui_output;

impl TuiContext {
    /// Whether the TUI shows a sub-agent's session.
    pub(crate) fn in_agent_view(&self) -> bool {
        self.side.as_ref().is_some_and(|side| side.agent.is_some())
    }

    /// Whether `key`, pressed while the viewed sub-agent runs, goes back to
    /// the main session: Ctrl+C on an empty prompt with no dialog or panel
    /// row taking it, as it does once the agent has finished. The running
    /// turn's keys took it before, where Ctrl+C stopped the agent as Esc
    /// does, so there was no way back while it ran short of stopping it.
    pub(crate) fn leaves_agent_view(&self, key: crossterm::event::KeyEvent) -> bool {
        use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};
        key.code == KeyCode::Char('c')
            && key.modifiers == KeyModifiers::CONTROL
            && key.kind != KeyEventKind::Release
            && self.in_agent_view()
            && self.menu.is_none()
            && !self.child_activity.panel_focused()
            && self.textarea.text().trim().is_empty()
    }

    /// What the empty prompt says in a side conversation or a sub-agent's
    /// session: what typing does there, and how to go back.
    pub(crate) fn side_placeholder(&self) -> Option<String> {
        let side = self.side.as_ref()?;
        Some(match &side.agent {
            Some(name) => format!("Message {name}... (Ctrl+C returns to the main session)"),
            None => "Ask a side question... (Ctrl+C returns to the main session)".to_string(),
        })
    }

    /// Open sub-agent `target`'s session: draw its turns and say which of
    /// them runs now, to follow. `main_turn` is the main session's turn
    /// the TUI left running to come here.
    pub(crate) async fn enter_agent(
        &mut self,
        target: PanelTarget,
        main_turn: Option<String>,
    ) -> Option<String> {
        use koda_client::protocol::session::SessionReadParams;
        use koda_client::protocol::turn::TurnStatus;
        let PanelTarget::Agent {
            name,
            session: Some(session),
            ..
        } = target
        else {
            return None;
        };
        if self.side.is_some() {
            tui_output::warn_msg(
                &mut self.scroll_buffer,
                "Return to the main session first: Ctrl+C on an empty prompt.".to_string(),
            );
            return None;
        }
        let read = self
            .client
            .request::<methods::SessionRead>(SessionReadParams {
                session_id: session.clone(),
                include_turns: true,
            })
            .await;
        let read = match read {
            Ok(read) => read.session,
            Err(e) => {
                tui_output::err_msg(
                    &mut self.scroll_buffer,
                    format!("Couldn't open {name}'s session: {e}"),
                );
                return None;
            }
        };
        let main = std::mem::replace(
            &mut self.session,
            TuiSession {
                id: session,
                instruction_sources: Vec::new(),
            },
        );
        let mut state = super::side::SideState::new(main, self.settings.clone(), main_turn);
        // As the TUI left it, which may be ahead of the settings reported.
        state.main_mode = self.mode;
        state.agent = Some(name.clone());
        state.main_vim = self.textarea.vim_state();
        self.side = Some(state);
        let shown = self.session.id.clone();
        match self.agent_vim.get(&shown).copied() {
            Some(state) => {
                self.textarea.restore_vim_state(state);
                self.input_session = shown;
            }
            None => self.input_box_for(&shown),
        }
        self.scroll_buffer.clear();
        self.renderer.forget_replies();
        self.scroll_buffer.push_lines([
            Line::styled(
                format!("  \u{2500}\u{2500}\u{2500} {name} (sub-agent) \u{2500}\u{2500}\u{2500}"),
                tui_output::DIM,
            ),
            Line::styled(
                "  What you type goes to it; Esc stops it. Ctrl+C on an empty prompt returns."
                    .to_string(),
                tui_output::DIM,
            ),
            Line::default(),
        ]);
        // Its turns as stored, the running one's items so far too, as a
        // session opened with a turn running is drawn; then that turn is
        // followed.
        for turn in &read.turns {
            self.renderer.replay_turn(turn, &mut self.scroll_buffer);
        }
        read.turns
            .last()
            .filter(|turn| turn.status == TurnStatus::InProgress)
            .map(|turn| turn.id.clone())
    }

    /// The sub-agents running in the session's turn, from the host, as
    /// Codex's TUI backfills its agent list from the server when it resumes
    /// or switches threads (`backfill_loaded_subagent_threads`). A turn the
    /// TUI follows again after leaving it, for a sub-agent's session or a
    /// side conversation, or that was running when the session was opened,
    /// started its agents unseen, so the panel had no row to open. The host
    /// lists the session's sub-agent sessions with what each is doing; a
    /// blocking one's running turn has its `InvokeAgent` call's id, which
    /// the row goes by, as the turn's own events name it. Background agents
    /// keep their own rows.
    pub(crate) async fn backfill_agents(&mut self) {
        use koda_client::protocol::session::{
            SessionListParams, SessionReadParams, SessionSortKey, SessionStatus,
        };
        use koda_client::protocol::turn::TurnStatus;
        let listed = self
            .client
            .request::<methods::SessionList>(SessionListParams {
                parent_session_id: Some(self.session.id.clone()),
                sort_key: Some(SessionSortKey::UpdatedAt),
                ..Default::default()
            })
            .await;
        let listed = match listed {
            Ok(listed) => listed.data,
            Err(e) => {
                tracing::warn!("couldn't list the session's sub-agents: {e}");
                return;
            }
        };
        let background: Vec<String> = self
            .child_activity
            .background_sessions()
            .map(str::to_string)
            .collect();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        for child in listed {
            if !matches!(child.status, Some(SessionStatus::Active { .. }))
                || background.contains(&child.id)
            {
                continue;
            }
            let read = self
                .client
                .request::<methods::SessionRead>(SessionReadParams {
                    session_id: child.id.clone(),
                    include_turns: true,
                })
                .await;
            let Some(turn) = read.ok().and_then(|read| {
                read.session
                    .turns
                    .into_iter()
                    .last()
                    .filter(|turn| turn.status == TurnStatus::InProgress)
            }) else {
                continue;
            };
            let ran = turn
                .started_at
                .map_or(0, |started| now.saturating_sub(started).max(0) as u64);
            self.child_activity.agent_running(
                &turn.id,
                child.agent_role.as_deref().unwrap_or("agent"),
                &child.id,
                std::time::Duration::from_secs(ran),
            );
        }
    }

    /// Stop `target`: a sub-agent's run (`turn/interrupt` to its session,
    /// or a background agent not started yet by its id), or a background
    /// process, as `x` on its row does.
    pub(crate) async fn stop_target(&mut self, target: PanelTarget) {
        use koda_client::protocol::background::BackgroundTerminalsTerminateParams;
        use koda_client::protocol::turn::TurnInterruptParams;
        let stopped = match &target {
            PanelTarget::Agent {
                session: Some(session),
                ..
            } => self
                .client
                .request::<methods::TurnInterrupt>(TurnInterruptParams {
                    session_id: session.clone(),
                    turn_id: String::new(),
                })
                .await
                .map(|_| ()),
            PanelTarget::Agent { id: Some(id), .. } | PanelTarget::Process { id } => self
                .client
                .request::<methods::SessionBackgroundTerminalsTerminate>(
                    BackgroundTerminalsTerminateParams {
                        session_id: self.host_session.clone(),
                        process_id: id.clone(),
                    },
                )
                .await
                .map(|_| ()),
            PanelTarget::Agent { .. } => return,
        };
        if let Err(e) = stopped {
            tui_output::warn_msg(&mut self.scroll_buffer, format!("Couldn't stop it: {e}"));
        }
        // Its row goes when the host's `changed` says it has stopped.
    }

    /// A prompt in a sub-agent's session while none of its turns runs:
    /// there is nothing to send it to.
    pub(crate) fn agent_prompt(&mut self) -> CommandOutcome {
        tui_output::warn_msg(
            &mut self.scroll_buffer,
            "This agent has finished: nothing is running to send it to. Ctrl+C on an empty \
             prompt returns to the main session."
                .to_string(),
        );
        CommandOutcome::Handled
    }
}
