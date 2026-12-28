//! Crossterm event routing during inference.
//!
//! Two free functions called from
//! [`super::select_loop::TuiContext::run_inference_turn`]'s
//! `SelectArm::Crossterm` arm:
//!
//!   - [`handle_crossterm_event_inline`] — the small dispatcher
//!     (resize / mouse / paste / key).
//!   - [`handle_inference_key_inline`] — the large key handler
//!     (approval / loop-cap / ask-user / feedback / general keys).
//!
//! These were extracted to free functions back in the original file
//! because the parent select holds a `&mut self.thread` borrow for the
//! whole turn future, which prevents any `&mut self`-taking method on
//! `TuiContext` from being called inside the select arm. Field-level
//! borrows let us pass exactly the slices of state each branch touches.
//!
//! `is_slash_command_attempt` (the #1211 guard) and `truncate_preview`
//! are private helpers used only inside the key handler, plus the
//! slash-guard regression tests.

use crate::input;
use crate::scroll_buffer::ScrollBuffer;
use crate::tui_types::{MenuContent, PromptMode};

use super::TurnCommand;
use crossterm::event::{Event, KeyCode, KeyModifiers};
use koda_client::protocol::item::{ApprovalDecision, ToolCallApprovalResponse, UserInputResponse};
use koda_client::protocol::mcp::{McpServerElicitationAction, McpServerElicitationRequestResponse};
use koda_client::protocol::rpc::RequestId;
use koda_client::protocol::state::{SandboxState, TrustMode};
use koda_client::protocol::turn::{LoopCapDecision, LoopCapResponse};
use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};
use tokio::sync::mpsc;

/// Route a crossterm event during inference (field-level borrows).
///
/// Extracted from the inline `tokio::select!` arm so the select body
/// stays small and readable. Returns true when the user asked to quit: the
/// turn has been told to stop, and Koda exits once it has.
#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_crossterm_event_inline(
    ev: Event,
    stop: &super::TurnStop,
    cmd_tx: &mpsc::Sender<TurnCommand>,
    scroll_buffer: &mut ScrollBuffer,
    (hist_y, hist_h): (u16, usize),
    menu: &mut MenuContent,
    prompt_mode: &mut PromptMode,
    pending_approval_id: &mut Option<RequestId>,
    textarea: &mut crate::composer::textarea::TextArea,
    mode: (&mut TrustMode, &SandboxState),
    completer: &mut crate::completer::InputCompleter,
    history: (&mut Vec<String>, &mut Vec<input::PasteList>),
    history_idx: &mut Option<usize>,
    pastes: &mut input::Pastes,
    input_history: (&crate::input_history::InputHistory, &str),
    child_activity: &mut crate::child_activity::ChildActivityTracker,
    plan_shown: &mut bool,
) -> bool {
    use crossterm::event::MouseEventKind;
    match ev {
        Event::Resize(_, _) => {
            let (w, _) = crossterm::terminal::size()
                .map(|(c, r)| (c as usize, r as usize))
                .unwrap_or((80, 24));
            // Use hist_h (history panel height), not full terminal height.
            scroll_buffer.clamp_offset(w, hist_h);
        }
        Event::Mouse(mouse) => {
            let (w, _) = crossterm::terminal::size()
                .map(|(c, r)| (c as usize, r as usize))
                .unwrap_or((80, 24));
            match mouse.kind {
                MouseEventKind::ScrollUp => scroll_buffer.scroll_up(3, w, hist_h),
                MouseEventKind::ScrollDown => scroll_buffer.scroll_down(3),
                // A click on a folded row opens or closes it. Nothing is
                // selected with the mouse mid-turn, so a press is a click.
                MouseEventKind::Down(crossterm::event::MouseButton::Left)
                    if mouse.row >= hist_y && usize::from(mouse.row - hist_y) < hist_h =>
                {
                    let row = usize::from(mouse.row - hist_y);
                    crate::fold_keys::click(scroll_buffer, row, w, hist_h);
                }
                _ => {}
            }
        }
        Event::Paste(text) => {
            let text = input::pasted_lines(&text);
            if let MenuContent::Question(question) = menu {
                question.paste(&text);
                return false;
            }
            // A clipboard with an image and no text, as at idle.
            if text.is_empty() {
                if !matches!(prompt_mode, PromptMode::WizardInput { .. }) {
                    let _ = cmd_tx.send(TurnCommand::PasteImage).await;
                }
            } else if input::is_large_paste(&text)
                && !matches!(prompt_mode, PromptMode::WizardInput { .. })
            {
                pastes.insert(textarea, &text);
            } else {
                textarea.insert_str(&text);
            }
        }
        // F4's focus mode, before Esc can stop the turn: in focus mode Esc
        // leaves it.
        Event::Key(key)
            if menu.is_none() && {
                let (w, _) = crossterm::terminal::size()
                    .map(|(c, r)| (c as usize, r as usize))
                    .unwrap_or((80, 24));
                crate::fold_keys::handle_key(scroll_buffer, key, w, hist_h)
            } => {}
        Event::Key(key) => {
            return handle_inference_key_inline(
                key,
                stop,
                cmd_tx,
                scroll_buffer,
                menu,
                prompt_mode,
                pending_approval_id,
                textarea,
                mode,
                completer,
                history,
                history_idx,
                pastes,
                input_history,
                child_activity,
                plan_shown,
            )
            .await;
        }
        Event::FocusGained => crate::notifications::set_focused(true),
        Event::FocusLost => crate::notifications::set_focused(false),
    }
    false
}

/// Handle a key event during inference (field-level borrows). Returns true
/// when the key asks Koda to quit.
#[allow(clippy::too_many_arguments)]
async fn handle_inference_key_inline(
    key: crossterm::event::KeyEvent,
    stop: &super::TurnStop,
    cmd_tx: &mpsc::Sender<TurnCommand>,
    scroll_buffer: &mut ScrollBuffer,
    menu: &mut MenuContent,
    prompt_mode: &mut PromptMode,
    pending_approval_id: &mut Option<RequestId>,
    textarea: &mut crate::composer::textarea::TextArea,
    mode: (&mut TrustMode, &SandboxState),
    completer: &mut crate::completer::InputCompleter,
    history: (&mut Vec<String>, &mut Vec<input::PasteList>),
    history_idx: &mut Option<usize>,
    pastes: &mut input::Pastes,
    input_history: (&crate::input_history::InputHistory, &str),
    child_activity: &mut crate::child_activity::ChildActivityTracker,
    plan_shown: &mut bool,
) -> bool {
    // Vim insert-mode Escape (PR 3 of #1178). Same rationale as in
    // `tui_context::events::handle_key`: route bare Esc to the textarea
    // for the INSERT → NORMAL transition before the inference-loop's
    // "Esc cancels inference" handler grabs it. The textarea decides via
    // `should_handle_vim_insert_escape` so this file does not need to
    // know whether vim is enabled.
    // A question's list has text of its own, which knows no vim.
    let asked = matches!(menu, MenuContent::Question(_));
    if !asked && textarea.should_handle_vim_insert_escape(key) {
        textarea.input(key);
        return false;
    }

    if handle_panel_key(key, menu, textarea, child_activity, cmd_tx).await {
        return false;
    }

    // Esc and Ctrl+C stop the turn from any dialog but the two below, so they
    // close it and fall through to the cascade after them. `n` is the way to reject and let the
    // model go on, and `f` the way to tell it why.
    // A sub-agent's request: Esc refuses that one call and the agent goes
    // on, as in Claude Code; the turn keeps running.
    if key.code == KeyCode::Esc
        && let MenuContent::Approval {
            id, agent: Some(_), ..
        } = menu
    {
        let id = id.clone();
        *menu = MenuContent::None;
        let _ = cmd_tx
            .send(TurnCommand::answer(
                id,
                ToolCallApprovalResponse {
                    decision: ApprovalDecision::Decline,
                },
            ))
            .await;
        return false;
    }
    // An MCP server's form or page: Esc closes it and the tool goes on without an
    // answer; the turn keeps running.
    if key.code == KeyCode::Esc && matches!(menu, MenuContent::AskUser { form: Some(_), .. }) {
        handle_ask_user_key(key, menu, prompt_mode, textarea, cmd_tx, scroll_buffer).await;
        return false;
    }
    // A closed file or folder: Esc keeps it closed, and the turn goes on.
    if key.code == KeyCode::Esc
        && let MenuContent::Question(question) = menu
        && let Some(no) = question.escape()
    {
        let id = question.id.clone();
        *menu = MenuContent::None;
        let _ = cmd_tx.send(TurnCommand::answer(id, no)).await;
        return false;
    }
    let stops_turn = key.code == KeyCode::Esc
        || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL));
    // A background agent outlives the turn, and so does its request.
    let outlives = matches!(
        menu,
        MenuContent::Approval {
            background: true,
            ..
        }
    );
    if stops_turn && !outlives {
        close_dialog(menu, prompt_mode, pending_approval_id, textarea);
    }

    if matches!(menu, MenuContent::Approval { .. }) && !stops_turn {
        handle_approval_key(
            key,
            menu,
            prompt_mode,
            pending_approval_id,
            textarea,
            scroll_buffer,
            cmd_tx,
        )
        .await;
        return false;
    }

    if matches!(menu, MenuContent::LoopCap { .. }) {
        handle_loop_cap_key(key, menu, cmd_tx).await;
        return false;
    }

    if let MenuContent::Question(question) = menu {
        if let Some(answer) = question.key(key) {
            let id = question.id.clone();
            let response = question.response(answer);
            *menu = MenuContent::None;
            let _ = cmd_tx.send(TurnCommand::answer(id, response)).await;
        }
        return false;
    }

    // AskUser: freeform text input during inference.
    // id is embedded in MenuContent::AskUser — no separate pending field needed.
    if matches!(menu, MenuContent::AskUser { .. })
        && matches!(prompt_mode, PromptMode::WizardInput { .. })
    {
        handle_ask_user_key(key, menu, prompt_mode, textarea, cmd_tx, scroll_buffer).await;
        return false;
    }

    // Feedback text input during inference
    if matches!(prompt_mode, PromptMode::WizardInput { .. }) && pending_approval_id.is_some() {
        handle_feedback_key(
            key,
            menu,
            prompt_mode,
            pending_approval_id,
            textarea,
            cmd_tx,
        )
        .await;
        return false;
    }

    // General keys during inference
    handle_general_key(
        key,
        stop,
        cmd_tx,
        scroll_buffer,
        textarea,
        HistoryState {
            history,
            history_idx,
            pastes,
            input_history,
        },
        TurnState {
            mode,
            completer,
            child_activity,
            plan_shown,
        },
    )
    .await
}

/// The prompt history a submitted line is recorded in.
struct HistoryState<'a> {
    history: (&'a mut Vec<String>, &'a mut Vec<input::PasteList>),
    history_idx: &'a mut Option<usize>,
    pastes: &'a mut input::Pastes,
    input_history: (&'a crate::input_history::InputHistory, &'a str),
}

/// The turn-level state the general keys act on.
struct TurnState<'a> {
    mode: (&'a mut TrustMode, &'a SandboxState),
    completer: &'a mut crate::completer::InputCompleter,
    child_activity: &'a mut crate::child_activity::ChildActivityTracker,
    plan_shown: &'a mut bool,
}

/// The panel below the prompt. True when it took the key.
async fn handle_panel_key(
    key: crossterm::event::KeyEvent,
    menu: &MenuContent,
    textarea: &crate::composer::textarea::TextArea,
    child_activity: &mut crate::child_activity::ChildActivityTracker,
    cmd_tx: &mpsc::Sender<TurnCommand>,
) -> bool {
    // The panel below the prompt, as Claude Code's subagent panel: `↓` on
    // an empty prompt with no dialog open focuses it; focused, it takes
    // `↑`/`↓`, Enter, `x` and Esc.
    if menu.is_none()
        && !child_activity.panel_focused()
        && key.code == KeyCode::Down
        && key.modifiers.is_empty()
        && textarea.text().is_empty()
        && child_activity.focus_panel()
    {
        return true;
    }
    match child_activity.panel_key(key) {
        crate::child_activity::PanelKey::NotMine => {}
        crate::child_activity::PanelKey::Handled => return true,
        crate::child_activity::PanelKey::Open(target) => {
            let _ = cmd_tx.send(TurnCommand::OpenAgent { target }).await;
            return true;
        }
        crate::child_activity::PanelKey::Stop(target) => {
            let _ = cmd_tx.send(TurnCommand::StopAgent { target }).await;
            return true;
        }
    }
    false
}

/// Y/S/A/C/N/F hotkeys of an approval dialog.
async fn handle_approval_key(
    key: crossterm::event::KeyEvent,
    menu: &mut MenuContent,
    prompt_mode: &mut PromptMode,
    pending_approval_id: &mut Option<RequestId>,
    textarea: &mut crate::composer::textarea::TextArea,
    scroll_buffer: &mut ScrollBuffer,
    cmd_tx: &mpsc::Sender<TurnCommand>,
) {
    let MenuContent::Approval {
        id,
        tool_name,
        detail,
        about,
        allow_for_session,
        always,
        background,
        ..
    } = menu
    else {
        return;
    };
    // Ctrl+Y and Ctrl+A are the input box's keys, not a yes.
    if !crate::tui_context::plain(key) {
        return;
    }
    let approval_id = id.clone();
    let background = *background;
    let decision = match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') => Some(ApprovalDecision::Accept),
        // Yes, and don't ask again this thread for this command or
        // file. Offered only for local changes inside the project.
        KeyCode::Char('s') | KeyCode::Char('S') if *allow_for_session => {
            Some(ApprovalDecision::AcceptForSession)
        }
        // A host for good: Claude Code's "Yes, and don't ask again".
        KeyCode::Char('a') | KeyCode::Char('A') if always.is_some() => {
            always
                .clone()
                .map(|amendment| ApprovalDecision::ApplyNetworkPolicyAmendment {
                    network_policy_amendment: amendment,
                })
        }
        // These commands for good, in this repository.
        KeyCode::Char('a') | KeyCode::Char('A')
            if about
                .as_ref()
                .is_some_and(|about| about.repository.is_some()) =>
        {
            Some(ApprovalDecision::AcceptForRepository)
        }
        KeyCode::Char('c') | KeyCode::Char('C') => {
            scroll_buffer.push_lines(match about {
                Some(about) => about.print(),
                None => crate::tui_viewport::whole_detail(tool_name, detail),
            });
            None
        }
        KeyCode::Char('n') | KeyCode::Char('N') => Some(ApprovalDecision::Decline),
        KeyCode::Char('f') | KeyCode::Char('F') if !background => {
            *prompt_mode = PromptMode::WizardInput {
                label: "Feedback".into(),
                mask: false,
            };
            *menu =
                MenuContent::WizardTrail(vec![("Action".into(), "Rejected with feedback".into())]);
            *pending_approval_id = Some(approval_id.clone());
            textarea.set_text_clearing_elements("");
            None
        }
        _ => None,
    };
    if let Some(d) = decision {
        *menu = MenuContent::None;
        let _ = cmd_tx
            .send(TurnCommand::answer(
                approval_id,
                ToolCallApprovalResponse { decision: d },
            ))
            .await;
    }
}

/// Y/N hotkeys of the loop-cap dialog.
async fn handle_loop_cap_key(
    key: crossterm::event::KeyEvent,
    menu: &mut MenuContent,
    cmd_tx: &mpsc::Sender<TurnCommand>,
) {
    let MenuContent::LoopCap { id } = menu else {
        return;
    };
    if !crate::tui_context::plain(key) {
        return;
    }
    let id = id.clone();
    let decision = match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') => Some(LoopCapDecision::Continue200),
        KeyCode::Char('n') | KeyCode::Char('N') => Some(LoopCapDecision::Stop),
        _ => None,
    };
    if let Some(decision) = decision {
        *menu = MenuContent::None;
        let _ = cmd_tx
            .send(TurnCommand::answer(id, LoopCapResponse { decision }))
            .await;
    }
}

/// Freeform text input of an `AskUser` dialog (or an MCP form) during inference.
async fn handle_ask_user_key(
    key: crossterm::event::KeyEvent,
    menu: &mut MenuContent,
    prompt_mode: &mut PromptMode,
    textarea: &mut crate::composer::textarea::TextArea,
    cmd_tx: &mpsc::Sender<TurnCommand>,
    scroll_buffer: &mut ScrollBuffer,
) {
    match (key.code, key.modifiers) {
        (KeyCode::Enter, m) if m.contains(KeyModifiers::ALT) => {
            textarea.insert_str("\n");
        }
        (KeyCode::Enter, KeyModifiers::NONE)
            if matches!(menu, MenuContent::AskUser { form: Some(_), .. }) =>
        {
            // An MCP server's form: the next field, or the answer.
            let answer = textarea.text().to_string();
            let MenuContent::AskUser {
                question,
                options,
                form: Some(form),
                ..
            } = menu
            else {
                return;
            };
            match form.submit(&answer) {
                Ok(None) => {
                    textarea.set_text_clearing_elements("");
                    *question = form.question();
                    *options = form.options();
                }
                Ok(Some(content)) => {
                    textarea.set_text_clearing_elements("");
                    let id = form.id.clone();
                    *prompt_mode = PromptMode::Chat;
                    *menu = MenuContent::None;
                    let _ = cmd_tx
                        .send(TurnCommand::answer(
                            id,
                            McpServerElicitationRequestResponse {
                                action: McpServerElicitationAction::Accept,
                                content: Some(content),
                            },
                        ))
                        .await;
                }
                Err(why) => crate::tui_output::warn_msg(scroll_buffer, why),
            }
        }
        (KeyCode::Esc, _) if matches!(menu, MenuContent::AskUser { form: Some(_), .. }) => {
            // The server's tool goes on without an answer.
            textarea.set_text_clearing_elements("");
            *prompt_mode = PromptMode::Chat;
            if let MenuContent::AskUser {
                id,
                form: Some(form),
                ..
            } = std::mem::replace(menu, MenuContent::None)
            {
                let _ = cmd_tx
                    .send(TurnCommand::answer(
                        id,
                        McpServerElicitationRequestResponse {
                            action: form.on_esc(),
                            content: None,
                        },
                    ))
                    .await;
            }
        }
        (KeyCode::Enter, KeyModifiers::NONE) => {
            let answer = textarea.text().to_string();
            textarea.set_text_clearing_elements("");
            *prompt_mode = PromptMode::Chat;
            if let MenuContent::AskUser { id, .. } = std::mem::replace(menu, MenuContent::None) {
                let _ = cmd_tx
                    .send(TurnCommand::answer(id, UserInputResponse { answer }))
                    .await;
            }
        }
        _ => {
            textarea.input(key);
        }
    }
}

/// Feedback text input for a rejected approval during inference.
async fn handle_feedback_key(
    key: crossterm::event::KeyEvent,
    menu: &mut MenuContent,
    prompt_mode: &mut PromptMode,
    pending_approval_id: &mut Option<RequestId>,
    textarea: &mut crate::composer::textarea::TextArea,
    cmd_tx: &mpsc::Sender<TurnCommand>,
) {
    match (key.code, key.modifiers) {
        (KeyCode::Enter, m) if m.contains(KeyModifiers::ALT) => {
            textarea.insert_str("\n");
        }
        (KeyCode::Enter, KeyModifiers::NONE) => {
            let feedback = textarea.text().to_string();
            textarea.set_text_clearing_elements("");
            *prompt_mode = PromptMode::Chat;
            *menu = MenuContent::None;
            if let Some(aid) = pending_approval_id.take() {
                let decision = if feedback.trim().is_empty() {
                    ApprovalDecision::Decline
                } else {
                    ApprovalDecision::DeclineWithFeedback { feedback }
                };
                let _ = cmd_tx
                    .send(TurnCommand::answer(
                        aid,
                        ToolCallApprovalResponse { decision },
                    ))
                    .await;
            }
        }
        _ => {
            textarea.input(key);
        }
    }
}

/// Enter during inference: run a mid-turn command, or steer the turn with the text.
async fn submit_steer(
    textarea: &mut crate::composer::textarea::TextArea,
    stop: &super::TurnStop,
    cmd_tx: &mpsc::Sender<TurnCommand>,
    scroll_buffer: &mut ScrollBuffer,
    hist: HistoryState<'_>,
) {
    let HistoryState {
        history,
        history_idx,
        pastes,
        input_history,
    } = hist;

    let text = textarea.text().to_string();
    if !text.trim().is_empty() {
        // #1211: reject slash-command attempts before they
        // silently steer. `/compact`, `/clear` etc. only run
        // through `dispatch_command` at idle; during inference
        // the queue-as-text path would inject them as raw user
        // input. Surface a visible warning so the user can
        // either Esc-interrupt or strip the leading slash to
        // queue as a real steer message. `/stop` is the one that
        // runs mid-turn, as in Codex: the overlay offers it.
        // `/side` (`/btw`) runs mid-turn, as in Codex: the turn goes
        // on and a side conversation opens.
        if let Some(question) = ["/side", "/btw"].iter().find_map(|command| {
            text.trim()
                .strip_prefix(command)
                .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        }) {
            let question = question.trim().to_string();
            textarea.set_text_clearing_elements("");
            let _ = cmd_tx.send(TurnCommand::Side { question }).await;
            return;
        }
        if matches!(text.trim(), "/stop" | "/clean") {
            textarea.set_text_clearing_elements("");
            stop.stop_background(scroll_buffer).await;
            return;
        }
        // `/goal` runs mid-turn: the goal can be paused, or changed,
        // without stopping the turn.
        if let Some(arg) = text
            .trim()
            .strip_prefix("/goal")
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            let arg = input::expand_pastes(arg, &pastes.list);
            textarea.set_text_clearing_elements("");
            stop.goal(&arg, scroll_buffer).await;
            return;
        }
        // One that starts a turn of its own waits for this one's end, as in
        // Codex and Claude Code, whose Enter queues it.
        if waits_for_turn(&text) {
            let hist = HistoryState {
                history,
                history_idx,
                pastes,
                input_history,
            };
            queue_text(textarea, cmd_tx, scroll_buffer, hist).await;
            return;
        }
        if is_slash_command_attempt(&text) {
            // It stays in the box: it may be a path that starts a message.
            crate::tui_output::warn_msg(
                scroll_buffer,
                "Slash commands are disabled during inference. \
                 Press Esc to interrupt, then run the command at idle."
                    .into(),
            );
            return;
        }
        textarea.set_text_clearing_elements("");
        history.0.push(text.clone());
        history.1.push(pastes.list.clone());
        input_history
            .0
            .push_with_pastes(input_history.1, &text, &pastes.list);
        *history_idx = None;

        let _ = cmd_tx.send(TurnCommand::Steer { text }).await;
    }
}

/// What the conversation shows of steering text the host has taken.
pub(super) fn steer_line(typed: &str) -> Line<'static> {
    Line::from(vec![
        Span::raw("  "),
        Span::styled("\u{1f4e5} Next: ", Style::default().fg(Color::Green)),
        Span::styled(
            truncate_preview(typed, 80),
            Style::default().fg(Color::DarkGray),
        ),
    ])
}

/// Tab during inference: complete the text, or queue it for after the turn.
async fn complete_or_queue(
    textarea: &mut crate::composer::textarea::TextArea,
    completer: &mut crate::completer::InputCompleter,
    cmd_tx: &mpsc::Sender<TurnCommand>,
    scroll_buffer: &mut ScrollBuffer,
    hist: HistoryState<'_>,
) {
    let current = textarea.text().to_string();
    if let Some(completed) = completer.complete(&current).await {
        textarea.set_text_clearing_elements("");
        textarea.insert_str(&completed);
    } else if !current.trim().is_empty() {
        // Nothing to complete.
        queue_text(textarea, cmd_tx, scroll_buffer, hist).await;
    }
}

/// Queue the text for after the turn, as Codex's Tab does. A slash command
/// queues too, and runs once the turn is over.
async fn queue_text(
    textarea: &mut crate::composer::textarea::TextArea,
    cmd_tx: &mpsc::Sender<TurnCommand>,
    scroll_buffer: &mut ScrollBuffer,
    hist: HistoryState<'_>,
) {
    let HistoryState {
        history,
        history_idx,
        pastes,
        input_history,
    } = hist;
    let text = textarea.text().to_string();
    textarea.set_text_clearing_elements("");
    history.0.push(text.clone());
    history.1.push(pastes.list.clone());
    input_history
        .0
        .push_with_pastes(input_history.1, &text, &pastes.list);
    *history_idx = None;
    scroll_buffer.push(Line::from(vec![
        Span::raw("  "),
        Span::styled("\u{23ed} Queued: ", Style::default().fg(Color::Green)),
        Span::styled(
            truncate_preview(&text, 80),
            Style::default().fg(Color::DarkGray),
        ),
    ]));
    let _ = cmd_tx.send(TurnCommand::Queue { text }).await;
}

/// Keys with no dialog open during inference. True when Koda should quit.
async fn handle_general_key(
    key: crossterm::event::KeyEvent,
    stop: &super::TurnStop,
    cmd_tx: &mpsc::Sender<TurnCommand>,
    scroll_buffer: &mut ScrollBuffer,
    textarea: &mut crate::composer::textarea::TextArea,
    hist: HistoryState<'_>,
    turn: TurnState<'_>,
) -> bool {
    let TurnState {
        mode,
        completer,
        child_activity,
        plan_shown,
    } = turn;
    match (key.code, key.modifiers) {
        (KeyCode::Enter, m) if m.contains(KeyModifiers::ALT) => {
            textarea.insert_str("\n");
        }
        // Enter during inference — default lane is "next" (mid-turn steer).
        // The text is sent directly to the engine as QueueNext; it will be
        // injected before the next provider request in the current turn.
        (KeyCode::Enter, KeyModifiers::NONE) => {
            submit_steer(textarea, stop, cmd_tx, scroll_buffer, hist).await;
        }
        (KeyCode::Esc, _) => {
            // `turn/interrupt` stops the turn, and its sub-agents with it;
            // their rows turn red until their last status arrives.
            // Background processes keep running until `/stop` (6f).
            stop.interrupt();
            child_activity.mark_agents_cancelling();
        }
        (KeyCode::Char('d'), m)
            if m.contains(KeyModifiers::CONTROL) && textarea.text().trim().is_empty() =>
        {
            // Ctrl+D on an empty composer quits, mid-turn as at idle, as in
            // Codex. The turn stops first, the way Esc stops it, so it is
            // saved before Koda exits. With text it deletes forward, below.
            stop.interrupt_to_quit();
            return true;
        }
        (KeyCode::Char('c'), m) if m.contains(KeyModifiers::CONTROL) => {
            // The same as Esc during a turn. The asymmetry shows up at
            // idle (Esc clears the composer, Ctrl+C arms quit); see the
            // idle handler in `tui_context::events`.
            stop.interrupt();
            child_activity.mark_agents_cancelling();
        }
        (KeyCode::Char('o'), m) if m.contains(KeyModifiers::CONTROL) => {
            // Ctrl+O: tool output in full, or folded again, as at idle.
            let full = !scroll_buffer.is_full();
            scroll_buffer.set_full(full);
        }
        (KeyCode::Char('t'), m) if m.contains(KeyModifiers::CONTROL) => {
            // Ctrl+T: hide or show the plan under the status line, as
            // Claude Code's task list.
            *plan_shown = !*plan_shown;
        }
        (KeyCode::Char('v'), m)
            if m == KeyModifiers::CONTROL
                || m == KeyModifiers::ALT
                || m == KeyModifiers::CONTROL | KeyModifiers::ALT =>
        {
            // The clipboard's image, as at idle.
            let _ = cmd_tx.send(TurnCommand::PasteImage).await;
        }
        (KeyCode::Char('x'), m) if m.contains(KeyModifiers::CONTROL) => {
            let _ = cmd_tx.send(TurnCommand::AllowHeldBack).await;
        }
        (KeyCode::BackTab, _) => {
            // Auto and Plan in turn. The host applies it once this turn
            // ends, as Codex's settings update does.
            let next = crate::mode::next(*mode.0);
            *mode.0 = next;
            stop.set_mode(next);
        }
        (KeyCode::Tab, KeyModifiers::NONE) => {
            complete_or_queue(textarea, completer, cmd_tx, scroll_buffer, hist).await;
        }
        (KeyCode::Up, m) if m.contains(KeyModifiers::ALT) && textarea.text().is_empty() => {
            let _ = cmd_tx.send(TurnCommand::Unqueue).await;
        }
        _ => {
            completer.reset();
            textarea.input(key);
        }
    }
    false
}

/// Close whatever dialog is open, along with its text box.
///
/// Used when the turn stops. The engine's wait ends with the turn, so an answer
/// to a dialog left on screen would go nowhere.
pub(super) fn close_dialog(
    menu: &mut MenuContent,
    prompt_mode: &mut PromptMode,
    pending_approval_id: &mut Option<RequestId>,
    textarea: &mut crate::composer::textarea::TextArea,
) {
    let typing = matches!(prompt_mode, PromptMode::WizardInput { .. });
    if typing {
        textarea.set_text_clearing_elements("");
        *prompt_mode = PromptMode::Chat;
    }
    if typing
        || matches!(
            menu,
            MenuContent::Approval { .. } | MenuContent::Question(_) | MenuContent::LoopCap { .. }
        )
    {
        *menu = MenuContent::None;
    }
    *pending_approval_id = None;
}

/// Detect a slash-command attempt typed during inference (#1211).
///
/// Slash commands (`/compact`, `/clear`, `/model`, …) are routed through
/// `dispatch_command` only at idle. During inference the Enter handler
/// would otherwise silently queue the text as a steer message — the
/// model would receive raw `/compact` as user input and the
/// command would never actually run. Trim leading whitespace so a
/// stray space doesn't mask the slash; trailing content is irrelevant
/// (a real word starting with `/` like a path `/etc/hosts` is still
/// rare enough mid-inference that the false positive is acceptable —
/// the warning tells the user how to recover).
fn is_slash_command_attempt(text: &str) -> bool {
    text.trim_start().starts_with('/')
}

/// Whether `text` is a command that starts a turn of its own, which Enter
/// queues during one: the desktop app's `waitsForTurn`.
fn waits_for_turn(text: &str) -> bool {
    let (name, args) = text
        .trim()
        .split_once(char::is_whitespace)
        .unwrap_or((text.trim(), ""));
    match name {
        "/compact" | "/init" => args.is_empty(),
        "/review" => true,
        "/plan" => !args.is_empty(),
        "/diff" => matches!(args.trim(), "commit" | "review"),
        _ => false,
    }
}

/// Truncate a string to `max_chars`, replacing newlines with ↵ and
/// appending "…" if it was shortened.
pub(super) fn truncate_preview(s: &str, max_chars: usize) -> String {
    let flat: String = s.chars().map(|c| if c == '\n' { '↵' } else { c }).collect();
    if flat.chars().count() <= max_chars {
        flat
    } else {
        let mut out: String = flat.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[test]
fn preview_truncates_only_when_characters_are_omitted() {
    for count in [30, 80] {
        let message = "你".repeat(count);
        assert_eq!(truncate_preview(&message, 80), message);
    }
    assert_eq!(
        truncate_preview(&"你".repeat(81), 80),
        "你".repeat(79) + "…"
    );
}

#[cfg(test)]
mod slash_guard_tests {
    //! Regression tests for #1211 — slash commands typed during
    //! inference must not silently steer.
    //!
    //! These pin the classifier (`is_slash_command_attempt`) that the
    //! Enter (QueueNext) handler consults before sending. The handlers themselves are deeply entangled with
    //! `TuiContext` field-borrows and the engine command channel — the
    //! cleanest unit-level surface is the classifier, so we keep these
    //! tests focused there. End-to-end coverage of the rejection path
    //! belongs in a future scripted-TUI test (none exists yet).

    use super::{is_slash_command_attempt, waits_for_turn};

    #[test]
    fn a_command_with_a_turn_of_its_own_waits() {
        let waiting = "/compact,/init, /review,/review main,/plan sort it,/diff commit";
        for text in waiting.split(',') {
            assert!(waits_for_turn(text), "{text}");
        }
        for text in [
            "/plan",
            "/diff",
            "/model",
            "/compactor",
            "review it",
            "/goal x",
        ] {
            assert!(!waits_for_turn(text), "{text}");
        }
    }

    #[test]
    fn bare_slash_command_is_detected() {
        assert!(is_slash_command_attempt("/compact"));
        assert!(is_slash_command_attempt("/clear"));
        assert!(is_slash_command_attempt("/model"));
    }

    #[test]
    fn slash_command_with_args_is_detected() {
        // The canonical victim: a slash command with an argument typed
        // during inference. Without the guard this becomes a steer message.
        assert!(is_slash_command_attempt("/model claude-haiku"));
        assert!(is_slash_command_attempt("/model gpt-4o"));
    }

    #[test]
    fn leading_whitespace_does_not_bypass_guard() {
        // A stray space is overwhelmingly more likely to be a typo on
        // a slash command than a real intent to steer with leading
        // whitespace. Trim before classifying so the guard isn't
        // trivially defeated.
        assert!(is_slash_command_attempt(" /compact"));
        assert!(is_slash_command_attempt("  /clear"));
        assert!(is_slash_command_attempt("\t/model gpt-4o"));
    }

    #[test]
    fn plain_text_is_allowed_through() {
        // The whole point of QueueNext during inference is mid-turn
        // steers — those must keep working unmolested.
        assert!(!is_slash_command_attempt("please use rust 2024 edition"));
        assert!(!is_slash_command_attempt("actually, skip the test for now"));
        assert!(!is_slash_command_attempt(""));
        assert!(!is_slash_command_attempt("   "));
    }

    #[test]
    fn mid_text_slash_is_not_a_command() {
        // A slash mid-message is a path / URL / regex / fraction —
        // not a command. Only a leading `/` (after trim) counts.
        assert!(!is_slash_command_attempt("check /etc/hosts for the entry"));
        assert!(!is_slash_command_attempt("see https://example.com/path"));
        assert!(!is_slash_command_attempt("the ratio is 1/2"));
    }
}

#[cfg(test)]
mod panel_key_tests {
    use super::*;
    use crossterm::event::KeyEvent;

    /// A key the focused sub-agent panel takes ends there: Esc that gives
    /// the prompt its keys back mustn't go on to interrupt the turn.
    #[tokio::test]
    async fn a_key_the_panel_takes_is_used() {
        let mut child_activity = crate::child_activity::ChildActivityTracker::default();
        child_activity.agent_started("call_1", "explore");
        assert!(child_activity.focus_panel());
        let (cmd_tx, _cmd_rx) = mpsc::channel(1);
        let textarea = crate::composer::textarea::TextArea::new();
        let key = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        assert!(
            handle_panel_key(
                key,
                &MenuContent::None,
                &textarea,
                &mut child_activity,
                &cmd_tx
            )
            .await
        );
        assert!(!child_activity.panel_focused());
    }
}
