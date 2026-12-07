//! `/memory`: the instruction files the session's prompt carries, from
//! `session/start`'s `instructionSources`, as Claude Code's `/memory` shows
//! its memory files.

use ratatui::text::{Line, Span};

use super::TuiContext;
use crate::tui_output::{self, BOLD, CYAN};

impl TuiContext {
    /// `/memory`.
    pub(crate) fn memory_command(&mut self) {
        let buffer = &mut self.scroll_buffer;
        tui_output::blank(buffer);
        tui_output::emit_line(buffer, Line::styled("  Memory", BOLD));
        tui_output::blank(buffer);
        let sources = &self.session.instruction_sources;
        if sources.is_empty() {
            tui_output::dim_msg(
                buffer,
                "Instructions: (none \u{2014} add an AGENTS.md to the project)".into(),
            );
        }
        for (i, source) in sources.iter().enumerate() {
            // A project file by its path in the project, as Codex's
            // `/status` lists them; anything else in full.
            let shown = std::path::Path::new(source)
                .strip_prefix(&self.project_root)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| source.clone());
            let label = if i == 0 {
                "  Instructions: "
            } else {
                "                "
            };
            tui_output::emit_line(
                buffer,
                Line::from(vec![Span::raw(label), Span::styled(shown, CYAN)]),
            );
        }
        tui_output::blank(buffer);
    }
}
