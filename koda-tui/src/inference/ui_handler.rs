//! The host's requests during inference become the TUI's dialogs.
//!
//! One free function called from
//! [`super::select_loop::TuiContext::run_inference_turn`] for each request
//! of the running turn: an approval (its diff drawn above the dialog), a
//! question from the model, and the loop cap. The dialog keeps the
//! request's id, and its answer goes back as the response to it
//! ([`super::TurnCommand::Answer`]).

use crate::notifications::Notification;
use crate::scroll_buffer::ScrollBuffer;
use crate::tui_types::{MenuContent, PromptMode};

use koda_client::protocol::ServerRequest;
use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};

/// Show `request` as its dialog (field-level borrows).
pub(crate) fn show_request(
    request: &ServerRequest,
    buffer: &mut ScrollBuffer,
    menu: &mut MenuContent,
    prompt_mode: &mut PromptMode,
    renderer: &mut crate::tui_render::TuiRenderer,
) {
    match request {
        ServerRequest::UserInput { id, params } => {
            crate::notifications::notify(Notification::UserInputRequested {
                question: params.question.clone(),
            });
            if !params.options.is_empty() {
                *menu = MenuContent::Question(Box::new(
                    crate::widgets::question_menu::QuestionMenu::new(
                        id.clone(),
                        params.question.clone(),
                        params.options.clone(),
                    ),
                ));
                return;
            }
            *prompt_mode = PromptMode::WizardInput {
                label: "Answer".into(),
                mask: false,
            };
            *menu = MenuContent::AskUser {
                id: id.clone(),
                question: params.question.clone(),
                options: Vec::new(),
                form: None,
            };
        }
        ServerRequest::McpServerElicitation { id, params } => {
            let form = crate::elicitation_form::ElicitationForm::new(id.clone(), params);
            crate::notifications::notify(Notification::UserInputRequested {
                question: format!("{}: {}", params.server_name, params.message),
            });
            *prompt_mode = PromptMode::WizardInput {
                label: "Answer".into(),
                mask: false,
            };
            *menu = MenuContent::AskUser {
                id: id.clone(),
                question: form.question(),
                options: form.options(),
                form: Some(Box::new(form)),
            };
        }
        ServerRequest::ToolCallApproval { id, params } => {
            let asker = params
                .agent
                .as_ref()
                .map(|agent| format!("{} asks: ", agent.name))
                .unwrap_or_default();
            crate::notifications::notify(Notification::ApprovalRequested {
                // Without the paths, which can say what is private.
                subject: match params.folder_access {
                    Some(_) => "reading something in a private folder".into(),
                    None if params.mac_apps.is_some() => {
                        "reading one of your Mac\u{2019}s apps".into()
                    }
                    None => format!("{asker}{}: {}", params.tool, params.detail),
                },
            });
            renderer.approval(&params.item_id, &params.changes, buffer);
            if let Some(folders) = &params.folder_access {
                *menu = MenuContent::Question(Box::new(
                    crate::widgets::question_menu::QuestionMenu::folders(id.clone(), folders),
                ));
                return;
            }
            if let Some(apps) = &params.mac_apps {
                *menu = MenuContent::Question(Box::new(
                    crate::widgets::question_menu::QuestionMenu::mac_apps(id.clone(), apps),
                ));
                return;
            }
            *menu = MenuContent::Approval {
                id: id.clone(),
                tool_name: params.tool.clone(),
                detail: params.detail.clone(),
                about: crate::approval_menu::AboutCommand::of(params),
                allow_for_session: params.allow_for_session,
                thread_label: thread_label(params),
                session_commands: joined_commands(params).to_vec(),
                always: params
                    .proposed_network_policy_amendments
                    .iter()
                    .find(|amendment| {
                        amendment.action
                            == koda_client::protocol::item::NetworkPolicyRuleAction::Allow
                    })
                    .cloned(),
                agent: params.agent.as_ref().map(|agent| match &agent.id {
                    Some(id) => format!("{} {id}", agent.name),
                    None => agent.name.clone(),
                }),
                background: params
                    .agent
                    .as_ref()
                    .is_some_and(|agent| agent.id.is_some()),
            };
        }
        ServerRequest::LoopCap { id, params } => {
            buffer.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    format!("\u{26a0} Hard cap reached ({} iterations)", params.cap),
                    Style::default().fg(Color::Yellow),
                ),
            ]));
            for name in &params.recent_tools {
                buffer.push(Line::from(vec![
                    Span::raw("    "),
                    Span::styled(
                        format!("\u{25cf} {name}"),
                        Style::default().fg(Color::DarkGray),
                    ),
                ]));
            }
            *menu = MenuContent::LoopCap { id: id.clone() };
            crate::notifications::notify(Notification::ApprovalRequested {
                subject: format!("Koda hit the iteration cap ({})", params.cap),
            });
        }
    }
}

/// The commands `s` covers when they are several, joined in one: each gets
/// a row of its own.
fn joined_commands(params: &koda_client::protocol::item::ToolCallApprovalParams) -> &[String] {
    match params.session_commands.as_deref() {
        Some(commands) if commands.len() > 1 => commands,
        _ => &[],
    }
}

/// What `s` covers on an approval, in the words the prompt shows: the host
/// a command asks to reach, as Codex's "allow this host", the command
/// prefix, as Claude Code's "don't ask again for `git commit:*`", or the
/// notes vault an edit is in, as Claude Code's "allow all edits". For
/// several commands, how many: their rows name them.
fn thread_label(params: &koda_client::protocol::item::ToolCallApprovalParams) -> Option<String> {
    if let Some(network) = &params.network_approval_context {
        return Some(format!("{} this thread", network.host));
    }
    if let Some(root) = &params.grant_root {
        return Some(format!("edits in {root} this thread"));
    }
    match params.session_commands.as_deref()? {
        [] => None,
        [command] => Some(format!("`{command}` this thread")),
        commands => Some(format!("these {} this thread", commands.len())),
    }
}
