//! Thread commands the TUI answers itself: `/new` (and `/clear`),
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
    /// `/archive`: "Archive this thread?", as Codex's TUI asks. Not in a
    /// side conversation, which goes when the TUI does, as Codex refuses it.
    pub(crate) fn ask_archive(&mut self) {
        if self.side.is_some() {
            tui_output::warn_msg(
                &mut self.scroll_buffer,
                "/archive is unavailable in side conversations. Press Ctrl+C on an empty \
                 prompt to return to the main thread first."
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

    /// Archive the thread the TUI is in (`thread/archive`) and quit, as
    /// Codex's TUI does: the terminal then says it was archived, and how to
    /// bring it back. If the host refuses, the TUI stays in it.
    pub(crate) async fn archive_current(&mut self) {
        use koda_client::protocol::thread::ThreadArchiveParams;
        let archived = self
            .client
            .request::<methods::ThreadArchive>(ThreadArchiveParams {
                thread_id: self.thread.id.clone(),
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
                format!("Failed to archive this thread: {e}"),
            ),
        }
    }

    /// `/new` and `/clear`: a new thread on the same model, as Codex's
    /// `/new` and Claude Code's `/clear` start one. The one left stays
    /// stored, for `/resume`.
    pub(crate) async fn start_new_thread(&mut self) {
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
        let opened = super::open_host_thread(&self.client, None, &named).await;
        let (opened, _, settings) = match opened {
            Ok(opened) => opened,
            Err(e) => {
                tui_output::err_msg(
                    &mut self.scroll_buffer,
                    format!("Couldn't start a new thread: {e:#}"),
                );
                return;
            }
        };
        let left = std::mem::replace(&mut self.host_thread, opened.id.clone());
        let _ = self
            .client
            .request::<methods::ThreadUnsubscribe>(
                koda_client::protocol::thread::ThreadUnsubscribeParams { thread_id: left },
            )
            .await;
        self.input_box_for(&opened.id);
        self.thread = opened;
        self.renderer.forget_replies();
        self.context_left = 100;
        self.mcp_stale = true;
        self.scroll_buffer.push_lines([
            Line::default(),
            Line::styled(
                "  \u{2500}\u{2500}\u{2500} new thread \u{2500}\u{2500}\u{2500}",
                tui_output::DIM,
            ),
            Line::default(),
        ]);
        // The TUI's mode carries over; the host checks it.
        self.opened(settings).await;
    }

    /// `/fork`: a copy of this thread, which the TUI switches to, as
    /// Codex's `/fork` does. The one left stays stored, for `/resume`.
    pub(crate) async fn fork_thread(&mut self) {
        let source = self.thread.id.clone();
        let mode = self.mode_chosen_while_archived();
        self.fork_from(&source, false, mode).await;
    }

    /// Fork `source` on the host (`thread/fork`) and switch to the copy.
    /// With `draw`, its earlier turns are drawn, as when the threads
    /// picker or `koda fork` opens one; after `/fork` they're on screen.
    /// `mode` is the copy's, if not the source's. False when the host
    /// refused, which leaves the TUI where it was.
    pub(crate) async fn fork_from(
        &mut self,
        source: &str,
        draw: bool,
        mode: Option<TrustMode>,
    ) -> bool {
        use koda_client::protocol::thread::ThreadForkParams;
        let forked = self
            .client
            .request::<methods::ThreadFork>(ThreadForkParams {
                thread_id: source.to_string(),
                config: settings::mode_config(mode),
                ..Default::default()
            })
            .await;
        let forked = match forked {
            Ok(forked) => forked.thread,
            Err(e) => {
                tui_output::err_msg(
                    &mut self.scroll_buffer,
                    format!("Couldn't fork the thread: {e}"),
                );
                return false;
            }
        };
        let left = std::mem::replace(&mut self.host_thread, forked.id.clone());
        // None when the source was archived, and the host had closed it.
        if !left.is_empty() && left != forked.id {
            let _ = self
                .client
                .request::<methods::ThreadUnsubscribe>(
                    koda_client::protocol::thread::ThreadUnsubscribeParams { thread_id: left },
                )
                .await;
        }
        self.input_box_for(&forked.id);
        self.thread = super::TuiThread {
            id: forked.id.clone(),
            instruction_sources: forked.instruction_sources.clone().unwrap_or_default(),
        };
        if let Some(mode) = forked.mode {
            self.mode = mode;
        }
        self.mcp_stale = true;
        if draw {
            // Until the host says how full the copy is. After `/fork` it is as
            // full as the thread it is one of.
            self.context_left = 100;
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

    /// `/status`: what the thread runs with, as Codex's `/status` and
    /// Claude Code's show it.
    pub(crate) async fn show_status(&mut self) {
        use koda_client::protocol::thread::ThreadReadParams;
        let name = self
            .client
            .request::<methods::ThreadRead>(ThreadReadParams {
                thread_id: self.thread.id.clone(),
                include_turns: false,
            })
            .await
            .ok()
            .and_then(|read| read.thread.name);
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
        let instructions = if self.thread.instruction_sources.is_empty() {
            "none".to_string()
        } else {
            self.thread.instruction_sources.join(", ")
        };
        let mut rows = vec![
            ("Thread", self.thread.id.clone()),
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

    /// `/rename <name>`: name the thread, as Codex's `/rename` and Claude
    /// Code's do; `/resume` lists it by that name.
    pub(crate) async fn rename_thread(&mut self, name: &str) {
        use koda_client::protocol::thread::ThreadNameSetParams;
        let name = name.trim();
        if name.is_empty() {
            tui_output::dim_msg(
                &mut self.scroll_buffer,
                "Usage: /rename <name>. /resume lists the thread by it.".into(),
            );
            return;
        }
        match self
            .client
            .request::<methods::ThreadNameSet>(ThreadNameSetParams {
                thread_id: self.thread.id.clone(),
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
    /// fork holds the main thread's turns, and its first question carries
    /// the boundary that marks where the side conversation starts.
    pub(crate) async fn rewind_thread(&mut self, count: &str) {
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
                    "This thread has {} turn{}; nothing to rewind that far.",
                    turns.len(),
                    if turns.len() == 1 { "" } else { "s" }
                ),
            );
            return;
        };
        let prompt = target.items.iter().find_map(|item| match &item.item {
            Item::UserMessage { content, .. } => {
                use crate::widgets::rewind_menu::{images_of, typed};
                Some((typed(content), images_of(content)))
            }
            _ => None,
        });
        let target = target.id.clone();
        self.rewind_to(&target, n as usize, prompt).await;
    }

    /// `/rewind` alone, or Esc twice on an empty prompt: the prompts you
    /// sent in this thread, newest first, as Claude Code's rewind menu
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
        // As many as a stored thread's turns are listed at once.
        let Some(turns) = self.newest_turns(100).await else {
            return;
        };
        let items = crate::widgets::rewind_menu::items(&turns);
        if items.is_empty() {
            tui_output::dim_msg(
                &mut self.scroll_buffer,
                "No prompt in this thread to rewind to.".into(),
            );
            return;
        }
        let dd =
            crate::widgets::dropdown::DropdownState::new(items, crate::widgets::rewind_menu::TITLE)
                .with_select_hint("enter rewind");
        self.menu = super::MenuContent::Rewind(dd);
    }

    /// The thread's latest `limit` turns, newest first, or `None` once the
    /// error is shown.
    async fn newest_turns(&mut self, limit: u32) -> Option<Vec<koda_client::protocol::turn::Turn>> {
        use koda_client::protocol::thread::{SortDirection, ThreadTurnsListParams};
        match self
            .client
            .request::<methods::ThreadTurnsList>(ThreadTurnsListParams {
                thread_id: self.thread.id.clone(),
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
    /// conversation (`thread/revert`), and put `prompt` back in an empty
    /// input box, with the images it was sent with.
    pub(crate) async fn rewind_to(
        &mut self,
        turn_id: &str,
        count: usize,
        prompt: Option<(String, Vec<crate::input::ImageData>)>,
    ) {
        use koda_client::protocol::thread::ThreadRevertParams;
        if let Err(e) = self
            .client
            .request::<methods::ThreadRevert>(ThreadRevertParams {
                thread_id: self.thread.id.clone(),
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
        // `/copy` counts the replies that are left.
        match self.newest_turns(100).await {
            Some(turns) => self.renderer.take_replies_of(turns.iter().rev()),
            None => self.renderer.forget_replies(),
        }
        if let Some((prompt, images)) = prompt.filter(|_| self.textarea.text().trim().is_empty()) {
            self.empty_box();
            self.pasted_images = crate::input::images_by_their_markers(&prompt, images);
            let markers = self.markers();
            self.mark_in_box(&prompt, markers);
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
