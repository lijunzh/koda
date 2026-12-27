//! The host's requests to the person, one on screen at a time.
//!
//! Sub-agents ask in the main thread, as in Claude Code and Codex, so several
//! requests can be open at once: the main agent's, a blocking sub-agent's, a
//! background agent's. The one on screen is answered first; the rest wait in
//! [`TuiContext::queued_requests`]. A background agent may ask while no turn
//! runs, so the idle loop shows and answers requests too.

use koda_client::ServerEvent;
use koda_client::protocol::ServerNotification;
use koda_client::protocol::item::{ApprovalDecision, ToolCallApprovalResponse};

use super::TuiContext;

/// How long the input box has to rest before a request takes the keys, as in
/// Codex (`PROMPT_TYPING_IDLE_DELAY`).
const TYPING_RESTS: std::time::Duration = std::time::Duration::from_secs(1);
use crate::tui_types::{MenuContent, PromptMode};

impl TuiContext {
    /// Take `message` if it is a request or a request's withdrawal: show it
    /// now when nothing else is asking, or queue it. Returns whether it was
    /// taken.
    pub(crate) fn take_request(&mut self, message: &ServerEvent) -> bool {
        match message {
            ServerEvent::Request(request) => {
                self.queued_requests.push_back(request.clone());
                self.show_next_request();
                true
            }
            // The host withdrew it (its sub-agent stopped, or the turn it
            // belonged to ended): drop it, from the screen too.
            ServerEvent::Notification(ServerNotification::ServerRequestResolved(resolved)) => {
                self.queued_requests
                    .retain(|request| request.id() != &resolved.request_id);
                if self.shown_request() == Some(&resolved.request_id) {
                    self.menu = MenuContent::None;
                    if matches!(self.prompt_mode, PromptMode::WizardInput { .. }) {
                        self.prompt_mode = PromptMode::Chat;
                        self.textarea.set_text_clearing_elements("");
                    }
                    self.pending_approval_id = None;
                }
                false
            }
            _ => false,
        }
    }

    /// Forget every request, on screen or queued: the connection they came
    /// over is gone, and the host sends again what it still waits on.
    pub(crate) fn drop_requests(&mut self) {
        self.queued_requests.clear();
        if self.shown_request().is_some() {
            self.menu = MenuContent::None;
            if matches!(self.prompt_mode, PromptMode::WizardInput { .. }) {
                self.prompt_mode = PromptMode::Chat;
                self.textarea.set_text_clearing_elements("");
            }
        }
        self.pending_approval_id = None;
    }

    /// Show the next queued request once nothing is asking, and the user isn't
    /// in the middle of a message or of giving a key.
    pub(crate) fn show_next_request(&mut self) {
        self.give_back_set_aside();
        if self.shown_request().is_some()
            || self.pending_approval_id.is_some()
            || self.provider_wizard.is_some()
        {
            return;
        }
        if !self.menu.is_none() && !matches!(self.menu, MenuContent::WizardTrail(_)) {
            return;
        }
        if self.queued_requests.is_empty() {
            return;
        }
        let rested = self.typed_at.map(|at| at.elapsed());
        if let Some(left) = rested.and_then(|rested| TYPING_RESTS.checked_sub(rested)) {
            self.frame_requester.schedule_frame_in(left);
            return;
        }
        let Some(request) = self.queued_requests.pop_front() else {
            return;
        };
        let draft = self.textarea.text().to_string();
        crate::inference::ui_handler::show_request(
            &request,
            &mut self.scroll_buffer,
            &mut self.menu,
            &mut self.prompt_mode,
            &mut self.renderer,
        );
        self.set_aside_for_dialog(draft);
        if matches!(self.menu, MenuContent::Question(_)) {
            self.child_activity.leave_panel();
        }
    }

    /// A dialog has just taken the input box: `draft`, the message that was in
    /// it, waits for it to close. It isn't an answer.
    pub(crate) fn set_aside_for_dialog(&mut self, draft: String) {
        if self.box_is_taken() && !draft.trim().is_empty() {
            self.textarea.set_text_clearing_elements("");
            self.set_aside = Some(draft);
        }
    }

    /// Whether a dialog or a wizard has the input box.
    pub(crate) fn box_is_taken(&self) -> bool {
        matches!(self.prompt_mode, PromptMode::WizardInput { .. })
    }

    /// The message set aside, back in the input box once no dialog has it.
    pub(crate) fn give_back_set_aside(&mut self) {
        if matches!(self.prompt_mode, PromptMode::Chat)
            && let Some(draft) = self.set_aside.take()
        {
            self.put_in_front(&draft);
        }
    }

    /// A key or a paste went to the input box, which had `before` in it. One
    /// that only moves the cursor counts, and so does the Enter that sent the
    /// message: the next letter may be one more of the same.
    pub(crate) fn note_typing(&mut self, before: &str, typed: bool) {
        let empty = before.is_empty() && self.textarea.text().is_empty();
        if self.shown_request().is_none() && (typed || !empty) {
            self.typed_at = Some(std::time::Instant::now());
        }
    }

    /// Whether a request is on screen, or its reason is being typed.
    pub(crate) fn is_asking(&self) -> bool {
        self.shown_request().is_some() || self.pending_approval_id.is_some()
    }

    /// Whether Koda waits for an answer, on screen or about to be.
    pub(crate) fn has_request(&self) -> bool {
        self.shown_request().is_some() || !self.queued_requests.is_empty()
    }

    /// The request on screen, if one is.
    fn shown_request(&self) -> Option<&koda_client::protocol::rpc::RequestId> {
        match &self.menu {
            MenuContent::Approval { id, .. }
            | MenuContent::AskUser { id, .. }
            | MenuContent::LoopCap { id } => Some(id),
            MenuContent::Question(question) => Some(&question.id),
            _ => None,
        }
    }

    /// An approval key while no turn runs: a background agent asked. `y`,
    /// `s` (when offered), `n`, and Esc, which refuses that one call. Returns
    /// whether the key was for it.
    pub(crate) async fn answer_idle_approval(&mut self, key: crossterm::event::KeyEvent) -> bool {
        use crossterm::event::KeyCode;
        let MenuContent::Approval {
            id,
            tool_name,
            detail,
            about,
            allow_for_session,
            always,
            ..
        } = &mut self.menu
        else {
            return false;
        };
        // Ctrl+C keeps its meaning.
        if key.code == KeyCode::Char('c')
            && key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL)
        {
            return false;
        }
        // Ctrl+Y and Ctrl+A are the input box's keys, not a yes.
        if !plain(key) {
            return true;
        }
        let decision = match (key.code, always.as_ref()) {
            // A host for good: Claude Code's "Yes, and don't ask again".
            (KeyCode::Char('a' | 'A'), Some(amendment)) => {
                ApprovalDecision::ApplyNetworkPolicyAmendment {
                    network_policy_amendment: amendment.clone(),
                }
            }
            (code, _) => match code {
                KeyCode::Char('y' | 'Y') => ApprovalDecision::Accept,
                KeyCode::Char('s' | 'S') if *allow_for_session => {
                    ApprovalDecision::AcceptForSession
                }

                KeyCode::Char('a' | 'A')
                    if about
                        .as_ref()
                        .is_some_and(|about| about.repository.is_some()) =>
                {
                    ApprovalDecision::AcceptForRepository
                }
                KeyCode::Char('c' | 'C') => {
                    let whole = match about {
                        Some(about) => about.print(),
                        None => crate::tui_viewport::whole_detail(tool_name, detail),
                    };
                    self.scroll_buffer.push_lines(whole);
                    return true;
                }
                KeyCode::Char('n' | 'N') | KeyCode::Esc => ApprovalDecision::Decline,
                // Anything else is held, so a stray key can't type into the
                // prompt behind the dialog.
                _ => return true,
            },
        };
        let id = id.clone();
        self.menu = MenuContent::None;
        if let Err(e) = self
            .client
            .resolve_server_request(
                id,
                serde_json::to_value(ToolCallApprovalResponse { decision }).unwrap_or_default(),
            )
            .await
        {
            tracing::warn!("an answer didn't reach Koda's host: {e}");
        }
        self.show_next_request();
        true
    }
}

/// Whether `key` is pressed without Ctrl, Alt or Cmd: only such a letter answers
/// a request.
pub(crate) fn plain(key: crossterm::event::KeyEvent) -> bool {
    key.modifiers
        .difference(crossterm::event::KeyModifiers::SHIFT)
        .is_empty()
}

/// Whether `ev` types something: a letter or a paste.
pub(crate) fn types(ev: &crossterm::event::Event) -> bool {
    match ev {
        crossterm::event::Event::Paste(_) => true,
        crossterm::event::Event::Key(key) => {
            matches!(key.code, crossterm::event::KeyCode::Char(_)) && plain(*key)
        }
        _ => false,
    }
}
