//! Session commands the TUI answers itself: `/new` (and `/clear`),
//! `/fork`, `/archive`, `/status`, `/rename` and `/init`, as Codex's TUI
//! and Claude Code have them.

use super::{CommandOutcome, TuiContext, TurnInput, settings};
use crate::tui_output;
use koda_client::protocol::methods;
use koda_client::protocol::state::TrustMode;
use ratatui::text::{Line, Span};

/// The instruction files `/init` won't overwrite: Koda reads either.
const INSTRUCTION_FILES: &[&str] = &["AGENTS.md", "CLAUDE.md"];

impl TuiContext {
    /// `/archive`: "Archive this session?", as Codex's TUI asks. Not in a
    /// side conversation, which goes when the TUI does, as Codex refuses it.
    pub(crate) fn ask_archive(&mut self) {
        if self.side.is_some() {
            tui_output::warn_msg(
                &mut self.scroll_buffer,
                "/archive is unavailable in side conversations. Press Ctrl+C on an empty \
                 prompt to return to the main session first."
                    .into(),
            );
            return;
        }
        let dd = crate::widgets::dropdown::DropdownState::new(
            crate::widgets::archive_menu::choices(),
            crate::widgets::archive_menu::TITLE,
        );
        self.menu = super::MenuContent::ArchiveConfirm(dd);
    }

    /// Archive the session the TUI is in (`session/archive`) and quit, as
    /// Codex's TUI does: the terminal then says it was archived, and how to
    /// bring it back. If the host refuses, the TUI stays in it.
    pub(crate) async fn archive_current(&mut self) {
        use koda_client::protocol::session::SessionArchiveParams;
        let archived = self
            .client
            .request::<methods::SessionArchive>(SessionArchiveParams {
                session_id: self.session.id.clone(),
                discard_worktree_changes: None,
            })
            .await;
        match archived {
            Ok(_) => {
                self.archived = true;
                self.should_quit = true;
            }
            Err(e) => tui_output::err_msg(
                &mut self.scroll_buffer,
                format!("Failed to archive this session: {e}"),
            ),
        }
    }

    /// `/new` and `/clear`: a new session on the same model, as Codex's
    /// `/new` and Claude Code's `/clear` start one. The one left stays
    /// stored, for `/resume`.
    pub(crate) async fn start_new_session(&mut self) {
        self.mode_on_pick = None;
        let named = settings::Named {
            provider: Some(self.settings.model_provider.clone()),
            base_url: Some(self.settings.base_url.clone()),
            model: Some(
                self.settings
                    .alias
                    .clone()
                    .unwrap_or_else(|| self.settings.model.clone()),
            ),
            mode: None,
        };
        let opened = super::open_host_session(&self.client, None, &named).await;
        let (opened, _, settings) = match opened {
            Ok(opened) => opened,
            Err(e) => {
                tui_output::err_msg(
                    &mut self.scroll_buffer,
                    format!("Couldn't start a new session: {e:#}"),
                );
                return;
            }
        };
        let left = std::mem::replace(&mut self.host_session, opened.id.clone());
        let _ = self
            .client
            .request::<methods::SessionUnsubscribe>(
                koda_client::protocol::session::SessionUnsubscribeParams { session_id: left },
            )
            .await;
        // A session the TUI opens starts its input box as the config says.
        crate::tui_context::start_vim_mode(&mut self.textarea);
        self.session = opened;
        self.renderer.forget_replies();
        self.context_left = 100;
        self.mcp_stale = true;
        self.scroll_buffer.push_lines([
            Line::default(),
            Line::styled(
                "  \u{2500}\u{2500}\u{2500} new session \u{2500}\u{2500}\u{2500}",
                tui_output::DIM,
            ),
            Line::default(),
        ]);
        // The TUI's mode carries over; the host checks it.
        self.opened(settings).await;
    }

    /// `/fork`: a copy of this session, which the TUI switches to, as
    /// Codex's `/fork` does. The one left stays stored, for `/resume`.
    pub(crate) async fn fork_session(&mut self) {
        let source = self.session.id.clone();
        let mode = self.mode_chosen_while_archived();
        self.fork_from(&source, false, mode).await;
    }

    /// Fork `source` on the host (`session/fork`) and switch to the copy.
    /// With `draw`, its earlier turns are drawn, as when the sessions
    /// picker or `koda fork` opens one; after `/fork` they're on screen.
    /// `mode` is the copy's, if not the source's. False when the host
    /// refused, which leaves the TUI where it was.
    pub(crate) async fn fork_from(
        &mut self,
        source: &str,
        draw: bool,
        mode: Option<TrustMode>,
    ) -> bool {
        use koda_client::protocol::session::SessionForkParams;
        let forked = self
            .client
            .request::<methods::SessionFork>(SessionForkParams {
                session_id: source.to_string(),
                config: settings::mode_config(mode),
                ..Default::default()
            })
            .await;
        let forked = match forked {
            Ok(forked) => forked.session,
            Err(e) => {
                tui_output::err_msg(
                    &mut self.scroll_buffer,
                    format!("Couldn't fork the session: {e}"),
                );
                return false;
            }
        };
        let left = std::mem::replace(&mut self.host_session, forked.id.clone());
        // None when the source was archived, and the host had closed it.
        if !left.is_empty() && left != forked.id {
            let _ = self
                .client
                .request::<methods::SessionUnsubscribe>(
                    koda_client::protocol::session::SessionUnsubscribeParams { session_id: left },
                )
                .await;
        }
        // A session the TUI opens starts its input box as the config says.
        crate::tui_context::start_vim_mode(&mut self.textarea);
        self.session = super::TuiSession {
            id: forked.id.clone(),
            instruction_sources: forked.instruction_sources.clone().unwrap_or_default(),
        };
        if let Some(mode) = forked.mode {
            self.mode = mode;
        }
        self.mcp_stale = true;
        if draw {
            self.renderer.forget_replies();
            super::replay_turns(&mut self.renderer, &forked.turns, &mut self.scroll_buffer);
        }
        let name = forked.name.unwrap_or_else(|| "Fork".to_string());
        let short = forked.id.get(..8).unwrap_or(&forked.id);
        tui_output::ok_msg(
            &mut self.scroll_buffer,
            format!("Forked into \"{name}\" ({short}). /resume goes back to the original."),
        );
        self.opened(forked.settings).await;
        true
    }

    /// `/status`: what the session runs with, as Codex's `/status` and
    /// Claude Code's show it.
    pub(crate) async fn show_status(&mut self) {
        use koda_client::protocol::session::SessionReadParams;
        let name = self
            .client
            .request::<methods::SessionRead>(SessionReadParams {
                session_id: self.session.id.clone(),
                include_turns: false,
            })
            .await
            .ok()
            .and_then(|read| read.session.name);
        let settings = &self.settings;
        let model = match &settings.alias {
            Some(alias) => format!("{alias} ({})", settings.model),
            None => settings.model.clone(),
        };
        let sandbox = if self.sandbox.available {
            self.sandbox.backend.clone()
        } else {
            format!("{} (unavailable)", self.sandbox.backend)
        };
        let instructions = if self.session.instruction_sources.is_empty() {
            "none".to_string()
        } else {
            self.session.instruction_sources.join(", ")
        };
        let mut rows = vec![
            ("Session", self.session.id.clone()),
            (
                "Name",
                name.unwrap_or_else(|| "(from the first prompt)".into()),
            ),
            ("Model", model),
            (
                "Provider",
                format!("{} at {}", settings.model_provider, settings.base_url),
            ),
            ("Mode", crate::mode::label(self.mode).to_string()),
            ("Sandbox", sandbox),
            (
                "Context",
                format!(
                    "{}% left of {} tokens",
                    self.context_left, settings.context_window
                ),
            ),
            ("Project", self.project_root.display().to_string()),
            ("Instructions", instructions),
            ("Koda", env!("CARGO_PKG_VERSION").to_string()),
        ];
        if let Some(effort) = &settings.effort {
            rows.insert(3, ("Effort", effort.clone()));
        }
        tui_output::emit_line(&mut self.scroll_buffer, Line::default());
        for (label, value) in rows {
            tui_output::emit_line(
                &mut self.scroll_buffer,
                Line::from(vec![
                    Span::styled(format!("  {label:<13}"), tui_output::DIM),
                    Span::raw(value),
                ]),
            );
        }
    }

    /// `/rename <name>`: name the session, as Codex's `/rename` and Claude
    /// Code's do; `/resume` lists it by that name.
    pub(crate) async fn rename_session(&mut self, name: &str) {
        use koda_client::protocol::session::SessionNameSetParams;
        let name = name.trim();
        if name.is_empty() {
            tui_output::dim_msg(
                &mut self.scroll_buffer,
                "Usage: /rename <name>. /resume lists the session by it.".into(),
            );
            return;
        }
        match self
            .client
            .request::<methods::SessionNameSet>(SessionNameSetParams {
                session_id: self.session.id.clone(),
                name: name.to_string(),
            })
            .await
        {
            Ok(_) => tui_output::ok_msg(&mut self.scroll_buffer, format!("Renamed to \"{name}\"")),
            Err(e) => tui_output::err_msg(&mut self.scroll_buffer, format!("{e}")),
        }
    }

    /// `/rewind [N]`: take the last `N` turns out of the conversation, as
    /// Codex's backtrack and Claude Code's `/rewind` do; the earliest one's
    /// prompt comes back to the input box to edit and send again. Files the
    /// turns changed stay as they are. Alone, it lists your prompts to pick
    /// from, as Claude Code's does ([`Self::open_rewind_list`]). Refused in
    /// a side conversation, as Codex refuses its backtrack there: the side's
    /// fork holds the main session's turns, and its first question carries
    /// the boundary that marks where the side conversation starts.
    pub(crate) async fn rewind_session(&mut self, count: &str) {
        use koda_client::protocol::item::Item;
        if self.in_side("/rewind") {
            return;
        }
        let count = count.trim();
        if count.is_empty() {
            self.open_rewind_list().await;
            return;
        }
        let n: u32 = match count.parse() {
            Ok(n) if (1..=100).contains(&n) => n,
            _ => {
                tui_output::dim_msg(
                    &mut self.scroll_buffer,
                    "Usage: /rewind [N]: pick a prompt to rewind to before, or take the last \
                     N turns (up to 100) out of the conversation."
                        .into(),
                );
                return;
            }
        };
        let Some(turns) = self.newest_turns(n).await else {
            return;
        };
        let Some(target) = turns.get(n as usize - 1) else {
            tui_output::dim_msg(
                &mut self.scroll_buffer,
                format!(
                    "This session has {} turn{}; nothing to rewind that far.",
                    turns.len(),
                    if turns.len() == 1 { "" } else { "s" }
                ),
            );
            return;
        };
        let prompt = target.items.iter().find_map(|item| match &item.item {
            Item::UserMessage { content, .. } => {
                Some(koda_client::protocol::turn::text_of(content))
            }
            _ => None,
        });
        let target = target.id.clone();
        self.rewind_to(&target, n as usize, prompt).await;
    }

    /// `/rewind` alone, or Esc twice on an empty prompt: the prompts you
    /// sent in this session, newest first, as Claude Code's rewind menu
    /// lists them; Enter rewinds to before the one picked.
    pub(crate) async fn open_rewind_list(&mut self) {
        // A `/rewind` queued behind a turn runs with what was typed since in
        // the box, where the prompt picked would go.
        if !self.textarea.text().trim().is_empty() {
            tui_output::dim_msg(
                &mut self.scroll_buffer,
                "Clear the input box first: the prompt you pick goes back into it.".into(),
            );
            return;
        }
        // As many as a stored session's turns are listed at once.
        let Some(turns) = self.newest_turns(100).await else {
            return;
        };
        let items = crate::widgets::rewind_menu::items(&turns);
        if items.is_empty() {
            tui_output::dim_msg(
                &mut self.scroll_buffer,
                "No prompt in this session to rewind to.".into(),
            );
            return;
        }
        let dd =
            crate::widgets::dropdown::DropdownState::new(items, crate::widgets::rewind_menu::TITLE)
                .with_select_hint("enter rewind");
        self.menu = super::MenuContent::Rewind(dd);
    }

    /// The session's latest `limit` turns, newest first, or `None` once the
    /// error is shown.
    async fn newest_turns(&mut self, limit: u32) -> Option<Vec<koda_client::protocol::turn::Turn>> {
        use koda_client::protocol::session::{SessionTurnsListParams, SortDirection};
        match self
            .client
            .request::<methods::SessionTurnsList>(SessionTurnsListParams {
                session_id: self.session.id.clone(),
                cursor: None,
                limit: Some(limit),
                sort_direction: Some(SortDirection::Desc),
            })
            .await
        {
            Ok(turns) => Some(turns.data),
            Err(e) => {
                tui_output::err_msg(&mut self.scroll_buffer, format!("{e}"));
                None
            }
        }
    }

    /// Take turn `turn_id` and the rest after it (`count` in all) out of the
    /// conversation (`session/revert`), and put `prompt` back in an empty
    /// input box.
    pub(crate) async fn rewind_to(&mut self, turn_id: &str, count: usize, prompt: Option<String>) {
        use koda_client::protocol::session::SessionRevertParams;
        if let Err(e) = self
            .client
            .request::<methods::SessionRevert>(SessionRevertParams {
                session_id: self.session.id.clone(),
                before_turn_id: turn_id.to_string(),
            })
            .await
        {
            tui_output::err_msg(&mut self.scroll_buffer, format!("{e}"));
            return;
        }
        let what = if count == 1 {
            "the last turn".to_string()
        } else {
            format!("the last {count} turns")
        };
        tui_output::ok_msg(
            &mut self.scroll_buffer,
            format!("Took {what} out of the conversation. Files they changed are as they were."),
        );
        if let Some(prompt) = prompt.filter(|_| self.textarea.text().trim().is_empty()) {
            self.textarea.set_text_clearing_elements("");
            self.textarea.insert_str(&prompt);
            tui_output::dim_msg(
                &mut self.scroll_buffer,
                "Its prompt is back in the input box: edit it, or send it again.".into(),
            );
        }
    }

    /// `/init`: ask the model to write `AGENTS.md`, as Codex's `/init`
    /// does, unless the project has an instruction file already.
    pub(crate) fn init_project(&mut self) -> CommandOutcome {
        if let Some(found) = INSTRUCTION_FILES
            .iter()
            .find(|file| self.project_root.join(file).exists())
        {
            tui_output::dim_msg(
                &mut self.scroll_buffer,
                format!("{found} already exists; /init leaves it as it is."),
            );
            return CommandOutcome::Handled;
        }
        CommandOutcome::StartInference(TurnInput {
            message: koda_client::protocol::slash_commands::INIT_PROMPT
                .trim_end()
                .to_string(),
            images: Vec::new(),
            mentions: Vec::new(),
            typed: "/init".to_string(),
            pastes: Vec::new(),
            pasted_images: Vec::new(),
        })
    }
}
