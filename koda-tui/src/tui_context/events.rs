//! Input event handling — keyboard, mouse, paste, clipboard, history.
//!
//! All methods are `impl TuiContext` extensions for the idle-mode event loop.

use super::*;

/// #1216: Window after the first idle Ctrl+C in which a second
/// Ctrl+C confirms exit. Long enough for muscle-memory "oops, I
/// didn't mean to quit" pauses, short enough that an unrelated
/// Ctrl+C minutes later won't accidentally exit.
pub(crate) const QUIT_ARM_WINDOW: std::time::Duration = std::time::Duration::from_millis(1500);

/// How long after a rewind put its prompt in the input box an Enter counts
/// as the one that picked it: longer than a double press, and than the half
/// second a held key takes to start repeating by macOS's default.
pub(crate) const REFILL_WINDOW: std::time::Duration = std::time::Duration::from_millis(750);

impl TuiContext {
    pub(crate) async fn handle_idle_event(&mut self, ev: Event) -> anyhow::Result<bool> {
        match ev {
            Event::Resize(_, _) => {
                // Clamp scroll offset for the new terminal dimensions.
                // Use history panel height, not full terminal height.
                let (w, _) = self.term_dims();
                let vh = (self.history_area_height as usize).max(1);
                self.scroll_buffer.clamp_offset(w, vh);
            }
            Event::Mouse(mouse) => {
                self.handle_mouse(mouse);
            }
            Event::Paste(text) => {
                let before = self.textarea.text().to_string();
                self.handle_idle_paste(&input::pasted_lines(&text));
                self.note_typing(&before, true);
            }
            Event::Key(key) => {
                let before = self.textarea.text().to_string();
                let answers = self.is_asking();
                let goes_on = self.handle_idle_key(key).await;
                if !answers {
                    self.note_typing(&before, crate::tui_context::types(&Event::Key(key)));
                }
                return goes_on;
            }
            Event::FocusGained => crate::notifications::set_focused(true),
            Event::FocusLost => crate::notifications::set_focused(false),
        }
        Ok(true)
    }

    pub(crate) fn handle_idle_paste(&mut self, text: &str) {
        self.close_rewind_list();
        self.refilled_at = None;
        // Text typed just before the paste may still be held as a possible
        // paste of its own (the burst): it goes in first, as it does before
        // a key, so the paste lands after it. Codex's `handle_paste` flushes
        // the same way (`chat_composer/paste_input.rs`).
        self.flush_paste_burst_before_modified_input();
        // A real paste ends the burst: what is typed next starts afresh.
        self.paste_burst.clear_after_explicit_paste();
        if !matches!(self.prompt_mode, PromptMode::WizardInput { .. }) {
            // An empty paste is a clipboard holding an image and no text:
            // iTerm2's Cmd+V sends one, as Claude Code notes.
            if text.is_empty() {
                if let Ok(image) = crate::clipboard_image::read() {
                    self.attach_image(image);
                }
                return;
            }
            // A file dropped on the terminal arrives as its path.
            if let Some(image) = input::dropped_image(text) {
                self.attach_image(image);
                return;
            }
        }
        // A large paste goes in as a marker, as Claude Code's does; the
        // text behind it is sent where the marker is.
        if matches!(self.prompt_mode, PromptMode::WizardInput { .. })
            || !input::is_large_paste(text)
        {
            self.textarea.insert_str(text);
        } else {
            self.pastes.insert(&mut self.textarea, text);
        }
        // A list open on what was typed goes by all of it now: left open on
        // `/goal`, it took the Enter and ran that without the paste.
        if matches!(self.menu, MenuContent::Slash(_) | MenuContent::File { .. }) {
            self.update_reactive_menu();
        }
    }

    /// Paste the clipboard's image as an `[Image #N]` marker at the
    /// cursor (Ctrl+V or Alt+V, as Claude Code and Codex bind it), or say
    /// why there is none.
    pub(crate) fn paste_clipboard_image(&mut self) {
        self.close_rewind_list();
        match crate::clipboard_image::read() {
            Ok(image) => self.attach_image(image),
            Err(e) => self.scroll_buffer.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(e.to_string(), Style::default().fg(Color::Yellow)),
            ])),
        }
    }

    /// Put `image` in the input box as an `[Image #N]` marker at the
    /// cursor; it goes with the prompt while the marker stays.
    pub(crate) fn attach_image(&mut self, image: input::ImageData) {
        // A prompt recalled from an earlier run may have this number's marker.
        let marker = loop {
            self.image_count += 1;
            let marker = format!("[Image #{}]", self.image_count);
            if !self.textarea.text().contains(&marker) {
                break marker;
            }
        };
        self.textarea.insert_element(&marker);
        self.pasted_images.push((marker, image));
    }

    pub(crate) async fn handle_idle_key(
        &mut self,
        key: crossterm::event::KeyEvent,
    ) -> anyhow::Result<bool> {
        // An Esc that arms the rewind list counts only if the next key is
        // the second Esc and reaches it: whatever else takes a key, a menu's
        // Esc included, disarms it.
        let armed = self.rewind_armed_at.take();
        let refilled = self.refilled_at.take();
        // Non-bracketed paste-burst integration (#1186). Any modified key
        // (Ctrl/Alt + something, special keys, etc.) commits whatever's
        // accumulated so the user's modifier sequence acts on the full
        // pasted content rather than a stale prefix. Plain `Char` events
        // are routed through the burst detector by the `_` arm below.
        // Before an open menu sees the key: a slash popup opened by the
        // typed start of `/mcp add …` took Enter while the rest was still
        // held, completed `/mcp `, and the held `p add …` landed after it.
        // Flushing first updates the menu to the whole text.
        if !is_plain_insertable_char(key) {
            self.flush_paste_burst_before_modified_input();
        }

        if let Some(handled) = self.handle_idle_key_before_match(key).await {
            return Ok(handled);
        }

        match (key.code, key.modifiers) {
            (KeyCode::Char('v'), m)
                if m == KeyModifiers::CONTROL
                    || m == KeyModifiers::ALT
                    || m == KeyModifiers::CONTROL | KeyModifiers::ALT =>
            {
                self.paste_clipboard_image();
            }
            (KeyCode::Enter, m) if m.contains(KeyModifiers::ALT) => {
                self.textarea.insert_str("\n");
            }
            (KeyCode::Enter, KeyModifiers::NONE)
                if refilled.is_some_and(|at| at.elapsed() < self.refill_window) =>
            {
                self.refilled_at = Some(std::time::Instant::now());
            }
            (KeyCode::Enter, KeyModifiers::NONE) => {
                return self.handle_idle_enter().await;
            }
            // In a message being written they move the cursor.
            (KeyCode::Up | KeyCode::Down, KeyModifiers::NONE)
            | (KeyCode::Char('p' | 'n'), KeyModifiers::CONTROL)
                if self.is_writing() =>
            {
                // `↓` on a command's start opens the list of commands.
                if key.code == KeyCode::Down && self.begins_a_command() {
                    self.idle_down();
                } else {
                    self.textarea.input(key);
                }
            }
            (KeyCode::Up, KeyModifiers::NONE) | (KeyCode::Char('p'), KeyModifiers::CONTROL) => {
                self.history_up();
            }
            (KeyCode::Down, KeyModifiers::NONE) | (KeyCode::Char('n'), KeyModifiers::CONTROL) => {
                self.idle_down();
            }
            (KeyCode::Esc, _) => {
                // Not while a wizard waits on the input box (an API key):
                // the prompt picked would go back into it.
                let chat = matches!(self.prompt_mode, PromptMode::Chat);
                if self.idle_escape(armed) && chat {
                    // As if `/rewind` were typed, so it is refused where
                    // commands are.
                    self.pending_command = Some("/rewind".to_string());
                }
            }
            (KeyCode::Char('c'), m) if m.contains(KeyModifiers::CONTROL) => {
                self.idle_ctrl_c();
            }
            (KeyCode::Char('d'), m) if m.contains(KeyModifiers::CONTROL) => {
                if self.textarea.text().to_string().trim().is_empty() {
                    self.should_quit = true;
                }
            }
            (KeyCode::Char('l'), m) if m.contains(KeyModifiers::CONTROL) => {
                // Ctrl+L: jump to bottom (re-engage sticky)
                self.scroll_buffer.scroll_to_bottom();
            }
            (KeyCode::Char('x'), m) if m.contains(KeyModifiers::CONTROL) => {
                self.allow_held_back().await;
            }
            (KeyCode::Char('r'), m) if m.contains(KeyModifiers::CONTROL) => {
                // Ctrl+R: reverse history search (closes any open menu first).
                // Not in a box that is an API key's, say: it is no message.
                if !self.box_is_taken() {
                    self.open_history_search();
                }
            }
            (KeyCode::Char('o'), m) if m.contains(KeyModifiers::CONTROL) => {
                // Ctrl+O: tool output in full, or folded again, as in
                // Claude Code. Works mid-turn too: it's only a redraw.
                let full = !self.scroll_buffer.is_full();
                self.scroll_buffer.set_full(full);
            }
            // `?` on an empty composer toggles the keybinding overlay
            // (#1194 / #1195). When the composer has any text, the `_`
            // arm below routes the `?` through the normal plain-char
            // path so users can still type `?` literally in their
            // prompts. Mirrors codex's `FooterMode::ShortcutOverlay`
            // toggle and claude-code's `?` handling in
            // `PromptInputFooterLeftSide`.
            (KeyCode::Char('?'), KeyModifiers::NONE)
                if composer_is_empty(&self.textarea, &self.paste_burst) =>
            {
                self.menu = MenuContent::ShortcutsOverlay;
            }
            // Scroll keys
            (KeyCode::PageUp, _) => {
                let (w, h) = self.term_dims();
                self.scroll_buffer.scroll_up(20, w, h);
            }
            (KeyCode::PageDown, _) => {
                self.scroll_buffer.scroll_down(20);
            }
            (KeyCode::Home, _) => {
                let (w, h) = self.term_dims();
                self.scroll_buffer.scroll_to_top(w, h);
            }
            (KeyCode::End, _) => {
                self.scroll_buffer.scroll_to_bottom();
            }
            (KeyCode::BackTab, _) => {
                // Auto and Plan in turn. The host applies the mode, records
                // it with the thread and reports it back.
                self.mode = crate::mode::next(self.mode);
                self.send_mode().await;
            }
            (KeyCode::Tab, KeyModifiers::NONE) => {
                self.idle_tab().await;
            }
            _ => {
                self.idle_plain_key(key);
            }
        }
        Ok(true)
    }

    /// The keys an open menu, the agent panel, folded rows and vim's insert
    /// mode take before the general keys. `Some` when one took the key.
    async fn handle_idle_key_before_match(
        &mut self,
        key: crossterm::event::KeyEvent,
    ) -> Option<bool> {
        // A background agent's request, while no turn runs.
        if matches!(self.menu, MenuContent::Approval { .. }) && self.answer_idle_approval(key).await
        {
            return Some(true);
        }
        // The panel below the prompt, as Claude Code's subagent panel: `↓`
        // on an empty prompt with no menu open focuses it; focused, it
        // takes `↑`/`↓`, Enter, `x` and Esc.
        if self.menu.is_none()
            && !self.child_activity.panel_focused()
            && key.code == crossterm::event::KeyCode::Down
            && key.modifiers.is_empty()
            && self.textarea.text().is_empty()
            && self.history_idx.is_none()
            && self.child_activity.focus_panel()
        {
            return Some(true);
        }
        match self.child_activity.panel_key(key) {
            crate::child_activity::PanelKey::NotMine => {}
            crate::child_activity::PanelKey::Handled => return Some(true),
            crate::child_activity::PanelKey::Open(target) => {
                if let Some(turn_id) = self.enter_agent(target, None).await {
                    self.follow_first = Some(turn_id);
                }
                return Some(true);
            }
            crate::child_activity::PanelKey::Stop(target) => {
                self.stop_target(target).await;
                return Some(true);
            }
        }
        if !self.menu.is_none()
            && let Some(consumed) = self.handle_menu_key(key).await
        {
            return Some(consumed);
        }
        // F4's focus mode: one folded row opened from the keyboard.
        if self.menu.is_none() {
            let (w, _) = self.term_dims();
            let h = (self.history_area_height as usize).max(1);
            if crate::fold_keys::handle_key(&mut self.scroll_buffer, key, w, h) {
                return Some(true);
            }
        }

        // Vim insert-mode Escape: route to the textarea so it transitions to
        // NORMAL mode. Without this short-circuit, the bare-Esc match arm
        // below (or the inference-loop's Esc-cancels-inference handler)
        // would consume the keystroke and the textarea would stay in INSERT,
        // making vim mode feel broken. PR 3 of #1178; the textarea owns the
        // "is this an insert-mode Esc that I should handle?" predicate so
        // we never need to mirror the vim_enabled/vim_mode state outside
        // the textarea.
        if self.textarea.should_handle_vim_insert_escape(key) {
            self.textarea.input(key);
            return Some(true);
        }
        None
    }

    /// `↓`: open the slash menu on a bare `/` token, else step forward in the history.
    fn idle_down(&mut self) {
        let input = self.textarea.text().to_string();
        let trimmed = input.trim_end();
        // ↓ on a bare `/`-prefixed token opens the slash menu instead
        // of scrolling history — matches CC behaviour.
        if trimmed.starts_with('/')
            && !trimmed.contains(' ')
            && let Some(dd) = crate::composer::slash_popup::from_input(
                &crate::composer::slash_popup::terminal_commands(),
                trimmed,
            )
        {
            self.menu = MenuContent::Slash(dd);
            return;
        }
        self.history_down();
    }

    /// Close the list of prompts to rewind to, if it is open: what goes in
    /// the input box is a new prompt, which Enter then sends, and a picked
    /// prompt would go back only to an empty box.
    pub(crate) fn close_rewind_list(&mut self) {
        if matches!(self.menu, MenuContent::Rewind(_)) {
            self.menu = MenuContent::None;
        }
    }

    /// Esc with nothing open: clear the prompt, or, pressed twice on an
    /// empty one, say the list of prompts to rewind to opens (`true`), as
    /// Claude Code's Esc Esc does. `armed` is when the Esc before this key
    /// armed it, if it did.
    fn idle_escape(&mut self, armed: Option<std::time::Instant>) -> bool {
        // #1216: Esc is the *contextual* cancel — dismiss
        // the thing you're in. Popup-Esc is already handled
        // upstream by `handle_menu_key`, so by the time we
        // reach this arm there's no popup. With text in the
        // composer it clears it; otherwise there is nothing to
        // do. Background processes keep running: `/stop` stops
        // them, as in Codex (6f). Esc doesn't arm quit; that's
        // Ctrl+C's job, below.
        //
        // Any Esc resets the quit-arm because the user is
        // clearly steering, not asking to exit.
        self.quit_armed_at = None;
        if !self.textarea.text().trim().is_empty() {
            // Vim's Normal mode: it cancels a pending `d`, and clears nothing.
            if self.textarea.is_vim_enabled() {
                self.textarea.input(crossterm::event::KeyEvent::new(
                    KeyCode::Esc,
                    KeyModifiers::NONE,
                ));
                return false;
            }
            self.textarea.set_text_clearing_elements("");
            self.history_idx = None;
            return false;
        }
        let now = std::time::Instant::now();
        let second = armed.is_some_and(|at| now.duration_since(at) <= self.rewind_window);
        if !second {
            self.rewind_armed_at = Some(now);
        }
        second
    }

    /// Ctrl+C: clear the composer, or go back from a side conversation, or arm quit.
    fn idle_ctrl_c(&mut self) {
        // #1216: Ctrl+C is the *hard interrupt* — the Unix
        // "abort / get me out" gesture. With text in the
        // composer it clears it; on an empty one it arms quit
        // on the first press and confirms on a second within
        // QUIT_ARM_WINDOW, as in Codex and Claude Code: a single
        // Ctrl+C never silently exits. Background processes keep
        // running until `/stop`, or until Koda exits (6f).
        let composer_dirty = !self.textarea.text().trim().is_empty();
        if !composer_dirty && self.side.is_some() {
            // In a side conversation, Ctrl+C goes back, as in Codex.
            self.quit_armed_at = None;
            self.leave_side_requested = true;
        } else if composer_dirty {
            self.quit_armed_at = None;
            self.textarea.set_text_clearing_elements("");
            self.history_idx = None;
        } else {
            let now = std::time::Instant::now();
            let confirmed = self
                .quit_armed_at
                .map(|t| now.duration_since(t) <= QUIT_ARM_WINDOW)
                .unwrap_or(false);
            if confirmed {
                self.should_quit = true;
            } else {
                self.quit_armed_at = Some(now);
                crate::tui_output::dim_msg(
                    &mut self.scroll_buffer,
                    "\u{26a0}  Press Ctrl+C again within 1.5s to exit (or Ctrl+D)".to_string(),
                );
            }
        }
    }

    /// Tab: complete the text, an `@` mention as an element.
    async fn idle_tab(&mut self) {
        let current = self.textarea.text().to_string();
        if let Some(completed) = self.completer.complete(&current).await {
            // Detect @-mention completion (PR 5 of #1178). The
            // completer's `find_last_at_token` rule matches an `@`
            // at start-of-input or after whitespace, and the
            // returned text is `"{prefix}@{path}"` with the
            // mention always reaching the end (no trailing space).
            // When that pattern fires, insert the mention as a
            // codex-port named element so:
            //   - it renders cyan (textarea.render_lines overlays
            //     element ranges automatically),
            //   - one Backspace deletes the entire path atomically
            //     (textarea.delete_backward snaps to atomic
            //     boundaries),
            //   - cycling Tab presses re-create the element with
            //     the next match (set_text_clearing_elements +
            //     insert_element naturally replaces the previous
            //     element — no manual cleanup needed).
            // Falls back to the plain insert_str path for slash
            // commands and `/model <name>` completions.
            if let Some(at_pos) = crate::completer::find_last_at_token(&completed) {
                let (prefix, mention) = completed.split_at(at_pos);
                self.textarea.set_text_clearing_elements(prefix);
                // Defensive: place cursor at end of prefix so the
                // mention is appended (not inserted at the textarea's
                // last cursor position, which `set_text_inner` only
                // clamps to text length — it never moves backward to
                // the end on its own when the previous cursor was
                // already inside the new shorter prefix).
                self.textarea.set_cursor(prefix.len());
                self.textarea.insert_element(mention);
            } else {
                self.textarea.set_text_clearing_elements("");
                self.textarea.insert_str(&completed);
            }
            self.completer.reset();
        }
    }

    /// Any other key: typed into the composer, through the paste-burst detector.
    fn idle_plain_key(&mut self, key: crossterm::event::KeyEvent) {
        self.history_idx = None;
        self.completer.reset();
        if let Some(ch) = plain_char(key) {
            // Non-bracketed paste-burst integration (#1186, Phase A).
            // For plain typed chars we ask the burst detector to
            // either swallow them into a buffer (when a paste-shaped
            // burst is in progress) or pass them through unchanged.
            // The buffer is committed in one shot by the timer arm
            // in [`TuiContext::run`] once the inter-key timeout
            // elapses, OR immediately when a non-Char key arrives
            // (handled at the top of `handle_idle_key` via
            // `flush_paste_burst_before_modified_input`).
            use crate::composer::paste_burst::CharDecision;
            let now = std::time::Instant::now();
            match self.paste_burst.on_plain_char_no_hold(now) {
                Some(CharDecision::BeginBuffer { retro_chars }) => {
                    // Retroactively grab the most recent `retro_chars`
                    // already-inserted bytes from the textarea, hand
                    // them back to the burst buffer, and start the
                    // active accumulation with the current char.
                    self.retro_grab_into_paste_burst(retro_chars, ch, now);
                }
                Some(CharDecision::BufferAppend) => {
                    self.paste_burst.append_char_to_buffer(ch, now);
                }
                // RetainFirstChar / BeginBufferFromPending are only
                // returned by `on_plain_char` (the held-first-char
                // variant); `on_plain_char_no_hold` never produces
                // them. Match exhaustively for clarity.
                Some(CharDecision::RetainFirstChar)
                | Some(CharDecision::BeginBufferFromPending) => {
                    self.textarea.input(key);
                }
                None => {
                    // Not bursting: insert normally.
                    self.textarea.input(key);
                }
            }
        } else {
            self.textarea.input(key);
        }
        self.update_reactive_menu();
    }

    pub(crate) async fn handle_idle_enter(&mut self) -> anyhow::Result<bool> {
        if matches!(self.prompt_mode, PromptMode::WizardInput { .. }) {
            self.handle_wizard_submit().await;
            return Ok(true);
        }

        let text = self.textarea.text().to_string();
        if !text.trim().is_empty() {
            self.textarea.set_text_clearing_elements("");
            self.history.push(text.clone());
            self.history_pastes.push(self.pastes.list.clone());
            self.input_history
                .push_with_pastes(&self.thread.id, &text, &self.pastes.list);
            self.history_idx = None;
            let images = self.pasted_images.clone();
            self.keep_images(&text, images);
            let icon = crate::mode::icon(self.mode);
            self.scroll_buffer
                .push_lines(crate::tui_output::sent_prompt(icon, &text));
            self.pending_command = Some(text);
        }
        Ok(true)
    }

    // ── History navigation ──────────────────────────────────────

    /// Terminal (width, height) for scroll math.
    pub(crate) fn term_dims(&self) -> (usize, usize) {
        let size = self.terminal.size().unwrap_or_default();
        (size.width as usize, size.height as usize)
    }

    // ── Mouse handling ────────────────────────────────────────

    fn handle_mouse(&mut self, mouse: crossterm::event::MouseEvent) {
        use crate::mouse_select::{Selection, VisualPos};
        use crossterm::event::{MouseButton, MouseEventKind};

        let (w, _) = self.term_dims();
        let hist_y = self.history_area_y;
        let hist_h = self.history_area_height;

        // Check if mouse is in the history area
        let in_history = mouse.row >= hist_y && mouse.row < hist_y + hist_h;

        // As any key but the second Esc does.
        if matches!(mouse.kind, MouseEventKind::Down(_)) {
            self.rewind_armed_at = None;
        }

        match mouse.kind {
            MouseEventKind::ScrollUp => self.scroll_buffer.scroll_up(3, w, hist_h as usize),
            MouseEventKind::ScrollDown => self.scroll_buffer.scroll_down(3),

            MouseEventKind::Down(MouseButton::Left) if in_history => {
                // Capture scroll position ONCE at click time; reuse for all
                // subsequent Drag events so coordinates stay stable even if
                // new lines are pushed during inference.
                let scroll_from_top = self.scroll_buffer.paragraph_scroll(hist_h as usize, w).0;
                let screen_row = mouse.row.saturating_sub(hist_y);
                let buffer_row = screen_row.saturating_add(scroll_from_top);
                self.mouse_selection = Some(Selection {
                    anchor: VisualPos {
                        row: buffer_row,
                        col: mouse.column,
                    },
                    cursor: VisualPos {
                        row: buffer_row,
                        col: mouse.column,
                    },
                    scroll_from_top,
                });
            }

            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(sel) = &mut self.mouse_selection {
                    // Auto-scroll when dragging above or below the history area
                    if mouse.row < hist_y {
                        self.scroll_buffer.scroll_up(1, w, hist_h as usize);
                    } else if mouse.row >= hist_y + hist_h {
                        self.scroll_buffer.scroll_down(1);
                    }

                    // Refresh scroll position after possible auto-scroll so
                    // the cursor tracks the new viewport, while the anchor
                    // (already in buffer space) stays pinned.
                    sel.scroll_from_top = self.scroll_buffer.paragraph_scroll(hist_h as usize, w).0;

                    // Clamp screen row to the history area bounds
                    let screen_row = mouse
                        .row
                        .max(hist_y)
                        .min(hist_y + hist_h.saturating_sub(1))
                        .saturating_sub(hist_y);
                    let buffer_row = screen_row.saturating_add(sel.scroll_from_top);
                    sel.cursor = VisualPos {
                        row: buffer_row,
                        col: mouse.column,
                    };
                }
            }

            MouseEventKind::Up(MouseButton::Left) => {
                if let Some(sel) = self.mouse_selection.take() {
                    // A click, not a drag: open or close the folded row
                    // under it, as Claude Code's fullscreen view does.
                    if sel.anchor == sel.cursor && in_history {
                        let row = usize::from(mouse.row - hist_y);
                        crate::fold_keys::click(&mut self.scroll_buffer, row, w, hist_h as usize);
                    }
                    // Only copy if the selection spans more than a click
                    if sel.anchor != sel.cursor {
                        let lines: Vec<Line<'_>> =
                            self.scroll_buffer.all_lines().cloned().collect();
                        let gutters: Vec<u16> = self.scroll_buffer.gutter_widths().collect();
                        let selected = crate::mouse_select::selected_rows(
                            &lines,
                            &gutters,
                            crate::scroll_buffer::text_width(w),
                            &sel,
                        );
                        let text = crate::mouse_select::selected_text(&lines, &selected);
                        if !text.is_empty() {
                            match crate::mouse_select::copy_to_clipboard(&text) {
                                Ok(msg) => {
                                    self.scroll_buffer.push(Line::from(vec![
                                        Span::styled(
                                            "  \u{1f4cb} ",
                                            Style::default().fg(Color::Green),
                                        ),
                                        Span::styled(msg, Style::default().fg(Color::Green)),
                                    ]));
                                }
                                Err(e) => {
                                    tracing::warn!("clipboard copy failed: {e}");
                                }
                            }
                        }
                    }
                }
            }

            _ => {}
        }
    }

    // ── History ────────────────────────────────────────────────

    /// Whether the input box has text of the user's own, which going through
    /// the history would replace: not an entry recalled and left as it was, with
    /// the cursor at an end of it. Codex's rule (`should_handle_navigation`).
    fn is_writing(&self) -> bool {
        let text = self.textarea.text();
        let recalled = self.history_idx.and_then(|idx| self.history.get(idx));
        let at_an_end = [0, text.len()].contains(&self.textarea.cursor());
        !text.is_empty() && !(at_an_end && recalled.is_some_and(|entry| entry == text))
    }

    /// Whether the input box has the start of a command, and nothing else.
    fn begins_a_command(&self) -> bool {
        let text = self.textarea.text().trim_end();
        let commands = crate::composer::slash_popup::terminal_commands();
        text.starts_with('/')
            && !text.contains(' ')
            && crate::composer::slash_popup::from_input(&commands, text).is_some()
    }

    fn history_up(&mut self) {
        if let Some(idx) =
            crate::composer::history_nav::history_up_index(self.history_idx, self.history.len())
        {
            self.history_idx = Some(idx);
            self.recall(idx);
        }
    }

    /// Put history entry `idx` in the input box with the pastes behind its
    /// markers, so sending it again sends them, as in Claude Code.
    pub(crate) fn recall(&mut self, idx: usize) {
        let text = self.history[idx].clone();
        let pastes = self.history_pastes.get(idx).cloned().unwrap_or_default();
        self.pastes.restore(&mut self.textarea, &text, pastes);
        // Only its own: two runs both have an `[Image #1]`, and an entry of the
        // earlier one mustn't be sent with this one's.
        let images = self.history_images.get(&idx).cloned().unwrap_or_default();
        for (marker, _) in &images {
            if let Some(at) = text.find(marker.as_str()) {
                self.textarea.add_element_range(at..at + marker.len());
            }
        }
        self.pasted_images = images;
    }

    /// Keep the `images` whose markers `text` holds with its entry in the
    /// history, so that a recalled prompt is sent with them again.
    pub(crate) fn keep_images(&mut self, text: &str, mut images: Vec<(String, input::ImageData)>) {
        images.retain(|(marker, _)| text.contains(marker.as_str()));
        if !images.is_empty()
            && let Some(entry) = self.history.iter().rposition(|typed| typed == text)
        {
            self.history_images.insert(entry, images);
        }
    }

    /// Empty the input box where a recalled prompt was in it.
    pub(crate) fn empty_box(&mut self) {
        self.pastes.restore(&mut self.textarea, "", Vec::new());
        self.pasted_images.clear();
    }

    /// Say which of the image markers in `text` have no image among `images`:
    /// the model gets only the words.
    pub(crate) fn warn_of_missing_images(
        &mut self,
        text: &str,
        images: &[(String, input::ImageData)],
    ) {
        let missing: Vec<String> = input::image_markers(text)
            .filter(|marker| !images.iter().any(|(m, _)| m == marker))
            .map(str::to_string)
            .collect();
        if !missing.is_empty() {
            crate::tui_output::warn_msg(
                &mut self.scroll_buffer,
                format!(
                    "Sent without {}: Koda keeps the images of earlier prompts only until it \
                     exits. Paste it again if the model should see it.",
                    missing.join(" and ")
                ),
            );
        }
    }

    fn history_down(&mut self) {
        let next =
            crate::composer::history_nav::history_down_index(self.history_idx, self.history.len());
        self.history_idx = next;
        match next {
            Some(idx) => self.recall(idx),
            None => self.empty_box(),
        }
    }

    // ── Reactive menu updates ───────────────────────────────────

    /// Show the host's answer to an `@` search, if the mention dropdown is
    /// what the input shows.
    pub(crate) fn refresh_mention_menu(&mut self) {
        if matches!(self.menu, MenuContent::None | MenuContent::File { .. }) {
            self.update_reactive_menu();
        }
    }

    fn update_reactive_menu(&mut self) {
        let after_input = self.textarea.text().to_string();
        let trimmed = after_input.trim_end();

        if trimmed.starts_with('/') && !trimmed.contains(' ') {
            if let Some(dd) = crate::composer::slash_popup::from_input(
                &crate::composer::slash_popup::terminal_commands(),
                trimmed,
            ) {
                self.menu = MenuContent::Slash(dd);
            } else if matches!(self.menu, MenuContent::Slash(_)) {
                self.menu = MenuContent::None;
            }
        } else if let Some((items, title, prefix)) = self.mention_items(&after_input) {
            if items.is_empty() {
                if matches!(self.menu, MenuContent::File { .. }) {
                    self.menu = MenuContent::None;
                }
            } else {
                self.menu = MenuContent::File {
                    dropdown: crate::widgets::dropdown::DropdownState::new(items, title),
                    prefix,
                };
            }
        } else if matches!(self.menu, MenuContent::Slash(_) | MenuContent::File { .. }) {
            self.menu = MenuContent::None;
        }
    }

    /// What the mention being typed at the end of `input` offers, as Codex's
    /// pickers do: `$` lists skills; `@` lists skills, then files. With the
    /// dropdown's title and the text before the mention. `None` when no
    /// mention is being typed.
    fn mention_items(
        &self,
        input: &str,
    ) -> Option<(
        Vec<crate::widgets::file_menu::FileItem>,
        &'static str,
        String,
    )> {
        use crate::widgets::file_menu::FileItem;
        let text = input.trim_end();
        let at = crate::completer::find_last_at_token(text);
        // A space after `$name` ends it: the picked skill is followed by one.
        let dollar = crate::completer::find_last_dollar_token(input);
        let skills = |partial: &str| {
            crate::completer::skill_matches(&self.skills, partial)
                .into_iter()
                .map(|skill| FileItem::skill(&skill.name, &skill.description))
        };
        match (at, dollar) {
            #[expect(
                clippy::string_slice,
                reason = "start is the byte index of an ASCII '$' from rfind on input, and text is input without trailing whitespace, so start + 1 and start are char boundaries in text"
            )]
            (_, Some(start)) if at.is_none_or(|at| start > at) => Some((
                skills(&text[start + 1..]).collect(),
                "\u{1f4da} Skills",
                text[..start].to_string(),
            )),
            #[expect(
                clippy::string_slice,
                reason = "start is the byte index of an ASCII '@' from char_indices on text, so start + 1 and start are char boundaries"
            )]
            // A file already picked (`@"my dir/notes.md"`) closes the list, so
            // a late answer for it doesn't reopen it and take the next Enter.
            (Some(start), _) if !crate::completer::is_closed_file_mention(&text[start + 1..]) => {
                // Without its quotes, so `@"my dir/"no` searches `my dir/no`.
                let partial = crate::completer::unquoted(&text[start + 1..]);
                // Skills before files, as Codex's `@` list orders them, so
                // a skill isn't buried under its own folder's files. A path
                // being typed (`@src/`) isn't a skill's name.
                let mut items: Vec<FileItem> = if partial.contains('/') {
                    Vec::new()
                } else {
                    skills(&partial).collect()
                };
                items.extend(
                    self.file_search
                        .matches(&partial)
                        .into_iter()
                        .map(|path| FileItem {
                            is_dir: path.ends_with('/'),
                            path,
                            skill: None,
                            resource: None,
                        }),
                );
                // The servers' resources, as Claude Code lists them with files.
                items.extend(
                    self.mcp
                        .resource_matches(&partial)
                        .into_iter()
                        .map(|(mention, about)| FileItem::resource(&mention, &about)),
                );
                Some((
                    items,
                    "\u{1f4c2} Files, skills and resources",
                    text[..start].to_string(),
                ))
            }
            _ => None,
        }
    }

    // ── Paste-burst integration (#1186) ─────────────────────────

    /// Drain the paste-burst buffer when its inter-key timeout has elapsed.
    ///
    /// Called from the idle-loop's `tokio::select!` timer arm when
    /// `paste_burst.is_active()` is true. The flushed text is dropped into
    /// the textarea as one `insert_str` so the user sees the entire paste
    /// commit at once instead of character-by-character.
    pub(crate) fn flush_paste_burst_if_due(&mut self) {
        use crate::composer::paste_burst::FlushResult;
        let now = std::time::Instant::now();
        match self.paste_burst.flush_if_due(now) {
            FlushResult::Paste(s) => {
                if !s.is_empty() {
                    self.textarea.insert_str(&s);
                    self.update_reactive_menu();
                }
            }
            FlushResult::Typed(ch) => {
                // The detector was holding a single fast first char and no
                // burst followed before the timeout. Insert it as normal
                // typed input. (`on_plain_char_no_hold` never produces this
                // path, but defensive: another path may eventually call the
                // hold variant and we want the same flush handler to cope.)
                self.textarea.insert_str(&ch.to_string());
                self.update_reactive_menu();
            }
            FlushResult::None => {}
        }
    }

    /// Eagerly drain the paste-burst buffer before a non-Char key event
    /// (Ctrl-X, Enter, arrow keys, etc.) is dispatched.
    ///
    /// Without this, a paste followed immediately by a modifier sequence
    /// would lose the buffered text or have it inserted *after* the
    /// modifier action takes effect — both bad. Always commit pending
    /// burst content first.
    pub(crate) fn flush_paste_burst_before_modified_input(&mut self) {
        if let Some(pasted) = self.paste_burst.flush_before_modified_input()
            && !pasted.is_empty()
        {
            self.textarea.insert_str(&pasted);
            self.update_reactive_menu();
        }
    }

    /// Retroactively grab the most recent `retro_chars` already-inserted
    /// chars from the textarea and seed the paste-burst buffer with them
    /// (plus the current char `ch`). Mirrors codex's chat_composer.rs
    /// pattern for the BeginBuffer decision.
    fn retro_grab_into_paste_burst(&mut self, retro_chars: u16, ch: char, now: std::time::Instant) {
        let cur = self.textarea.cursor();
        let txt = self.textarea.text();
        let safe_cur = clamp_to_char_boundary(txt, cur);
        #[expect(
            clippy::string_slice,
            reason = "safe_cur is clamped to a char boundary by clamp_to_char_boundary"
        )]
        let before = &txt[..safe_cur];
        if let Some(grab) = self
            .paste_burst
            .decide_begin_buffer(now, before, retro_chars as usize)
        {
            if !grab.grabbed.is_empty() {
                self.textarea.replace_range(grab.start_byte..safe_cur, "");
            }
            // The paste detector is now active. Append the current
            // char (which never made it into the textarea) to the
            // buffer so it's part of the eventual paste commit.
            self.paste_burst.append_char_to_buffer(ch, now);
        } else {
            // Detector decided the prefix isn't paste-shaped enough
            // (no whitespace, < 16 chars). Insert the current char
            // as normal typed input so we don't lose it.
            self.textarea.input(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Char(ch),
                crossterm::event::KeyModifiers::NONE,
            ));
        }
    }
}

// ── Module-level helpers ───────────────────────────────────

/// Whether the composer holds no text at all. A paste that's still arriving
/// counts: the burst detector moves what was typed out of the textarea into
/// its own buffer, so mid-paste the textarea alone reads as empty. Taking
/// that for empty made a pasted `?` open the shortcuts overlay, which then
/// swallowed the next key, so "is it ok? yes" arrived as "is it okyes".
fn composer_is_empty(
    textarea: &crate::composer::textarea::TextArea,
    burst: &crate::composer::paste_burst::PasteBurst,
) -> bool {
    textarea.text().is_empty() && !burst.is_active()
}

/// Returns true when `key` is a plain insertable character (no Ctrl/Alt
/// modifiers, just `KeyCode::Char(_)` with at most Shift held). The
/// paste-burst detector only owns this slice of the keyspace; everything
/// else (Enter, arrows, Ctrl-X, etc.) flushes the burst eagerly.
fn is_plain_insertable_char(key: crossterm::event::KeyEvent) -> bool {
    plain_char(key).is_some()
}

/// Extract the plain `char` from a `KeyEvent` if it represents typed
/// text (not a modifier-augmented action). Mirrors `is_plain_insertable_char`
/// but returns the char itself, since the paste-burst path needs both the
/// classification and the value.
fn plain_char(key: crossterm::event::KeyEvent) -> Option<char> {
    use crossterm::event::{KeyCode, KeyModifiers};
    match (key.code, key.modifiers) {
        (KeyCode::Char(c), m)
            if !m.contains(KeyModifiers::CONTROL) && !m.contains(KeyModifiers::ALT) =>
        {
            Some(c)
        }
        _ => None,
    }
}

/// Clamp a byte offset down to the nearest char boundary in `s`. UTF-8
/// safety: `replace_range` panics if either bound is mid-codepoint, so we
/// always round the cursor down before slicing. Mirrors codex's
/// `Self::clamp_to_char_boundary` helper.
fn clamp_to_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx > s.len() {
        idx = s.len();
    }
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

// ═══════════════════════════════════════════════════════════════
//  Tests
// ═══════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    // Bring file-private helpers (`plain_char`, `is_plain_insertable_char`,
    // `clamp_to_char_boundary`) into scope. Lost in the merge skew between
    // #1189 (added paste_burst tests using these helpers) and #1190
    // (composer extraction, which moved the history-nav tests out of
    // this module — carrying the `use super::*` with them).
    use super::*;

    #[test]
    fn a_paste_still_arriving_counts_as_text() {
        use crate::composer::paste_burst::PasteBurst;
        use crate::composer::textarea::TextArea;
        let textarea = TextArea::new();
        let mut burst = PasteBurst::default();
        assert!(composer_is_empty(&textarea, &burst));
        // Mid-paste: the typed text sits in the detector's buffer and the
        // textarea is empty, so a `?` now is part of the paste.
        burst.begin_with_retro_grabbed("is it ok".into(), std::time::Instant::now());
        assert!(textarea.text().is_empty());
        assert!(!composer_is_empty(&textarea, &burst));
    }

    // ── @-mention named-element wiring (PR 5 of #1178) ───────────────────
    //
    // Tests the textarea-side behavior the Tab handler relies on without
    // spinning up a full `TuiContext`. The handler does:
    //   if let Some(at_pos) = find_last_at_token(&completed) {
    //       let (prefix, mention) = completed.split_at(at_pos);
    //       textarea.set_text_clearing_elements(prefix);
    //       textarea.insert_element(mention);
    //   }
    // Each test exercises a different invariant of that flow.

    use crate::completer::find_last_at_token;
    use crate::composer::textarea::TextArea;

    /// Simulates the Tab handler's @-mention branch end-to-end, returning
    /// the resulting textarea so tests can assert on text + element state.
    fn simulate_at_mention_completion(prefix: &str, mention: &str) -> TextArea {
        let completed = format!("{prefix}{mention}");
        let at_pos = find_last_at_token(&completed)
            .expect("test fixture must include an @-token in the completed text");
        let (split_prefix, split_mention) = completed.split_at(at_pos);
        let mut ta = TextArea::new();
        ta.set_text_clearing_elements(split_prefix);
        ta.set_cursor(split_prefix.len());
        ta.insert_element(split_mention);
        ta
    }

    /// After Tab on `explain @src/m\t` the textarea text equals the full
    /// completion AND the `@src/main.rs` portion is registered as exactly
    /// one named element. This is the core PR 5 invariant.
    #[test]
    fn at_mention_completion_creates_one_element_for_the_path() {
        let ta = simulate_at_mention_completion("explain ", "@src/main.rs");
        assert_eq!(ta.text(), "explain @src/main.rs");
        let elements = ta.text_elements();
        assert_eq!(
            elements.len(),
            1,
            "exactly one element must wrap the @-mention"
        );
        let elem = &elements[0];
        assert_eq!(
            &ta.text()[elem.byte_range.start..elem.byte_range.end],
            "@src/main.rs",
            "element range must cover the full @-mention including the @"
        );
    }

    /// Cycling Tab (e.g. `main.rs` → `lib.rs`) replaces the previous
    /// element rather than accumulating two. The handler clears the
    /// textarea via `set_text_clearing_elements` before inserting the new
    /// mention, which by design drops all prior elements.
    #[test]
    fn cycling_at_mention_completion_replaces_previous_element() {
        let mut ta = simulate_at_mention_completion("explain ", "@src/main.rs");
        // Second Tab cycles to a different file — simulate by re-running the
        // same handler logic on the fresh "completed" string.
        let completed = "explain @src/lib.rs";
        let at_pos = find_last_at_token(completed).unwrap();
        let (prefix, mention) = completed.split_at(at_pos);
        ta.set_text_clearing_elements(prefix);
        ta.set_cursor(prefix.len());
        ta.insert_element(mention);

        assert_eq!(ta.text(), "explain @src/lib.rs");
        let elements = ta.text_elements();
        assert_eq!(elements.len(), 1, "cycling must replace, not accumulate");
        assert_eq!(
            &ta.text()[elements[0].byte_range.start..elements[0].byte_range.end],
            "@src/lib.rs"
        );
    }

    /// One Backspace at end-of-element deletes the entire `@path` span
    /// atomically (the codex-port `delete_backward` snaps to atomic
    /// boundaries, of which an element start is one). This is the
    /// user-visible UX win that motivated PR 5: no more 12 backspaces
    /// to undo a long file path.
    #[test]
    fn one_backspace_deletes_entire_at_mention_atomically() {
        let mut ta = simulate_at_mention_completion("explain ", "@src/main.rs");
        ta.delete_backward(1);
        assert_eq!(
            ta.text(),
            "explain ",
            "single backspace must wipe the whole @-mention element"
        );
        assert!(
            ta.text_elements().is_empty(),
            "deleting the element must also remove it from the element list"
        );
    }

    // ── Paste-burst integration helpers (#1186) ────────────────────

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    #[test]
    fn plain_char_extracts_typed_char_with_no_modifiers() {
        assert_eq!(
            plain_char(key(KeyCode::Char('a'), KeyModifiers::NONE)),
            Some('a')
        );
        assert_eq!(
            plain_char(key(KeyCode::Char('A'), KeyModifiers::SHIFT)),
            Some('A')
        );
    }

    #[test]
    fn plain_char_rejects_modified_chars() {
        // Ctrl-c, Ctrl-d, etc. are thread-control bindings; they MUST NOT
        // route through the paste-burst detector.
        assert_eq!(
            plain_char(key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            None
        );
        assert_eq!(
            plain_char(key(KeyCode::Char('d'), KeyModifiers::CONTROL)),
            None
        );
        assert_eq!(plain_char(key(KeyCode::Char('a'), KeyModifiers::ALT)), None);
    }

    #[test]
    fn plain_char_rejects_special_keys() {
        // Enter, arrows, function keys, etc. are non-Char codes; they
        // need their own match arms in handle_idle_key, not paste-burst.
        assert_eq!(plain_char(key(KeyCode::Enter, KeyModifiers::NONE)), None);
        assert_eq!(plain_char(key(KeyCode::Up, KeyModifiers::NONE)), None);
        assert_eq!(plain_char(key(KeyCode::Tab, KeyModifiers::NONE)), None);
        assert_eq!(plain_char(key(KeyCode::Esc, KeyModifiers::NONE)), None);
    }

    #[test]
    fn is_plain_insertable_char_agrees_with_plain_char() {
        // The classifier and the value-extractor must always agree, since
        // `handle_idle_key` uses the classifier as a guard for the
        // pre-flush call AND `_` arm uses the extractor for the routing
        // decision — a divergence would silently desync the two.
        let cases = [
            (key(KeyCode::Char('a'), KeyModifiers::NONE), true),
            (key(KeyCode::Char('A'), KeyModifiers::SHIFT), true),
            (key(KeyCode::Char('c'), KeyModifiers::CONTROL), false),
            (key(KeyCode::Enter, KeyModifiers::NONE), false),
            (key(KeyCode::Up, KeyModifiers::NONE), false),
        ];
        for (k, expected) in cases {
            assert_eq!(
                is_plain_insertable_char(k),
                expected,
                "classifier disagreed with extractor for {:?}",
                k
            );
            assert_eq!(plain_char(k).is_some(), expected);
        }
    }

    #[test]
    fn clamp_to_char_boundary_handles_ascii() {
        let s = "hello";
        assert_eq!(clamp_to_char_boundary(s, 0), 0);
        assert_eq!(clamp_to_char_boundary(s, 3), 3);
        assert_eq!(clamp_to_char_boundary(s, 5), 5);
        assert_eq!(
            clamp_to_char_boundary(s, 99),
            5,
            "out-of-bounds must clamp to s.len()"
        );
    }

    #[test]
    fn clamp_to_char_boundary_handles_multibyte() {
        // 'café' = c (1) + a (1) + f (1) + é (2 bytes) = 5 bytes.
        let s = "café";
        assert_eq!(s.len(), 5);
        // Position 4 is mid-codepoint (between the two bytes of é).
        // Must round DOWN to 3 (the byte just before é).
        assert_eq!(
            clamp_to_char_boundary(s, 4),
            3,
            "mid-codepoint cursor must round down to the previous boundary"
        );
        // Position 5 is end of string — already a boundary.
        assert_eq!(clamp_to_char_boundary(s, 5), 5);
    }
}
