//! What an approval prompt says about a command: the model's question, what
//! Koda reads in the command itself, and the command behind a key. The desktop
//! app's card says the same (`approvalQuestion` in its `requests.ts`).

use koda_client::protocol::item::{CommandReadingTone, ToolCallApprovalParams};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

/// An approval about a command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AboutCommand {
    question: String,
    why: Option<String>,
    lines: Vec<(CommandReadingTone, String)>,
    /// The command, a statement each: `c` prints them.
    pub steps: Vec<String>,
    /// What `y` does: `delete`, `commit and push`.
    pub yes: String,
    /// The repository `a` keeps the yes for.
    pub repository: Option<String>,
    /// `c` was pressed.
    pub printed: bool,
}

impl AboutCommand {
    /// `None` for a request that has no command Koda read.
    pub fn of(params: &ToolCallApprovalParams) -> Option<Self> {
        let reading = params.reading.as_ref()?;
        let question = match (&params.network_approval_context, &params.question) {
            (Some(network), _) => format!("Let Koda's commands reach {}?", network.host),
            (None, Some(question)) => question.clone(),
            (None, None) if params.outside_sandbox => "Run this outside the sandbox?".into(),
            (None, None) => "Run this command?".into(),
        };
        let yes = match params.network_approval_context {
            Some(_) => "approve",
            None => reading.yes.strip_prefix("Yes, ").unwrap_or("approve"),
        };
        Some(Self {
            question,
            why: params.reason.clone(),
            lines: reading
                .lines
                .iter()
                .map(|line| (line.tone, line.text.clone()))
                .collect(),
            steps: reading.steps.clone(),
            yes: yes.to_string(),
            repository: params.repository.clone(),
            printed: false,
        })
    }

    /// The rows above the keys, and above what `s` covers.
    pub fn rows(&self) -> Vec<Line<'static>> {
        let dim = Style::default().fg(Color::DarkGray);
        let mut rows = vec![Line::from(Span::styled(
            format!("  {}", self.question),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ))];
        if let Some(why) = &self.why {
            rows.push(Line::from(Span::styled(format!("  why: {why}"), dim)));
        }
        rows.extend(self.lines.iter().map(|(tone, text)| match tone {
            CommandReadingTone::Warning => Line::from(Span::styled(
                format!("  \u{26a0} {text}"),
                Style::default().fg(Color::Red),
            )),
            CommandReadingTone::Plain => {
                Line::from(Span::styled(format!("  \u{203a} {text}"), dim))
            }
            CommandReadingTone::Clear => {
                Line::from(Span::styled(format!("  \u{2713} {text}"), dim))
            }
        }));
        rows
    }

    /// The command, for the conversation, once.
    pub fn print(&mut self) -> Vec<Line<'static>> {
        if std::mem::replace(&mut self.printed, true) {
            return Vec::new();
        }
        self.steps
            .iter()
            .flat_map(|step| step.lines())
            .map(|line| Line::from(format!("    {line}")))
            .collect()
    }
}

/// The last part of a folder's path, as a person names it.
pub fn folder_name(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}
