//! `/context` through Koda's host: what fills the context window, by
//! category, from `session/context/read`, as Claude Code's `/context` shows
//! it. `/context all` lists every MCP tool; a bare `/context` the largest.

use koda_client::protocol::context::{ContextBreakdown, ContextItem, SessionContextReadParams};
use koda_client::protocol::methods;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::TuiContext;
use crate::tui_output::{self, BOLD, DIM};

/// MCP tools a bare `/context` lists, largest first.
const TOOLS_SHOWN: usize = 10;

/// Cells in the bar across the window.
const BAR_CELLS: usize = 40;

impl TuiContext {
    /// `/context`, or `/context all`.
    pub(crate) async fn context_command(&mut self, arg: Option<&str>) {
        let read = self
            .client
            .request::<methods::SessionContextRead>(SessionContextReadParams {
                session_id: self.host_session.clone(),
            })
            .await;
        match read {
            Ok(read) => {
                let all = arg.is_some_and(|a| a.trim() == "all");
                for line in context_lines(&read.context, &self.project_root, all) {
                    tui_output::emit_line(&mut self.scroll_buffer, line);
                }
            }
            Err(e) => tui_output::err_msg(&mut self.scroll_buffer, format!("Context: {e}")),
        }
    }
}

/// Tokens as Claude Code writes them: `950`, `12.6K`, `1M`.
fn tokens(n: u64) -> String {
    let short = |n: f64, unit: &str| {
        let text = format!("{n:.1}");
        format!("{}{unit}", text.strip_suffix(".0").unwrap_or(&text))
    };
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => short(n as f64 / 1_000.0, "K"),
        _ => short(n as f64 / 1_000_000.0, "M"),
    }
}

/// The breakdown as `/context` prints it: the total, a bar, a row per
/// category, then the MCP tools and memory files. Paths in the project are
/// shown relative to it.
pub(crate) fn context_lines(
    context: &ContextBreakdown,
    project_root: &std::path::Path,
    all: bool,
) -> Vec<Line<'static>> {
    let c = &context.categories;
    let gray = Color::Gray;
    // In the order Claude Code lists them; the first three have colours of
    // their own, as in its Context card.
    let window: [(&str, u64, Color); 10] = [
        ("Messages", c.messages, Color::Blue),
        ("System tools", c.system_tools, Color::Rgb(230, 120, 60)),
        ("MCP tools", c.mcp_tools, Color::Green),
        ("System prompt", c.system_prompt, gray),
        ("Skills", c.skills, gray),
        ("Memory files", c.memory_files, gray),
        ("MCP server instructions", c.mcp_server_instructions, gray),
        ("Since last update", c.since_last_update, gray),
        ("Autocompact buffer", c.autocompact_buffer, Color::DarkGray),
        ("Free space", c.free_space, Color::DarkGray),
    ];
    let percent = |n: u64| format!("{:.1}%", context.percent(n));
    let mut lines = vec![
        Line::default(),
        Line::from(vec![
            Span::styled("  Context  ", BOLD),
            Span::raw(format!(
                "{:.0}% used  {} / {} tokens",
                context.percent(context.used),
                tokens(context.used),
                tokens(context.context_window),
            )),
        ]),
        bar(context, &window),
        Line::default(),
    ];
    let row = |label: &str, n: u64, share: String, dot: Style| {
        Line::from(vec![
            Span::raw("  "),
            Span::styled("\u{25a0} ", dot),
            Span::raw(format!("{label:<26}")),
            Span::raw(format!("{:>8}", tokens(n))),
            Span::styled(format!("{share:>8}"), DIM),
        ])
    };
    for (label, n, colour) in window {
        // Koda measures afresh on each call and read, so a reply since is
        // rare: its row shows only when there is one.
        if label == "Since last update" && n == 0 {
            continue;
        }
        lines.push(row(label, n, percent(n), Style::new().fg(colour)));
    }
    if c.mcp_tools_deferred > 0 {
        lines.push(row(
            "MCP tools (deferred)",
            c.mcp_tools_deferred,
            "\u{2014}".into(),
            DIM,
        ));
    }

    if !context.mcp_tools.is_empty() {
        lines.push(Line::default());
        lines.push(Line::styled(
            format!("  MCP tools ({})", context.mcp_tools.len()),
            BOLD,
        ));
        let shown = if all {
            context.mcp_tools.len()
        } else {
            TOOLS_SHOWN
        };
        lines.extend(context.mcp_tools.iter().take(shown).map(item));
        let rest = context.mcp_tools.len().saturating_sub(shown);
        if rest > 0 {
            lines.push(Line::styled(
                format!("    \u{2026} {rest} more (/context all)"),
                DIM,
            ));
        }
    }
    if !context.memory_files.is_empty() {
        lines.push(Line::default());
        lines.push(Line::styled(
            format!("  Memory files ({})", context.memory_files.len()),
            BOLD,
        ));
        lines.extend(context.memory_files.iter().map(|file| {
            let shown = std::path::Path::new(&file.name)
                .strip_prefix(project_root)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| file.name.clone());
            item(&ContextItem {
                name: shown,
                ..file.clone()
            })
        }));
    }

    lines
}

/// One MCP tool or memory file.
fn item(item: &ContextItem) -> Line<'static> {
    let mut spans = vec![
        Span::raw(format!("    {:<40}", item.name)),
        Span::raw(format!("{:>8}", tokens(item.tokens))),
    ];
    if item.deferred {
        spans.push(Span::styled("  deferred", DIM));
    }
    Line::from(spans)
}

/// The window as a bar, each category's share in its colour, the free
/// space and buffer as dim dots.
fn bar(context: &ContextBreakdown, window: &[(&str, u64, Color)]) -> Line<'static> {
    let mut spans = vec![Span::raw("  ")];
    let mut filled = 0;
    for (label, n, colour) in window {
        if matches!(*label, "Autocompact buffer" | "Free space") {
            continue;
        }
        let cells = (context.percent(*n) * BAR_CELLS as f64 / 100.0).round() as usize;
        let cells = cells.min(BAR_CELLS - filled);
        if cells > 0 {
            spans.push(Span::styled(
                "\u{2588}".repeat(cells),
                Style::new().fg(*colour),
            ));
            filled += cells;
        }
    }
    spans.push(Span::styled("\u{00b7}".repeat(BAR_CELLS - filled), DIM));
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use koda_client::protocol::context::ContextCategories;

    fn text(lines: &[Line<'_>]) -> String {
        lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn tokens_are_written_short() {
        for (n, shown) in [
            (950, "950"),
            (12_600, "12.6K"),
            (113_900, "113.9K"),
            (33_000, "33K"),
            (1_000_000, "1M"),
            (1_250_000, "1.2M"),
        ] {
            assert_eq!(tokens(n), shown, "{n}");
        }
    }

    /// The rows Claude Code's `/context` has, with the window's share; a
    /// deferred row with a dash; the largest MCP tools, then how many more;
    /// memory files relative to the project; Since last update only when
    /// a reply came after the measure.
    #[test]
    fn the_breakdown_prints_a_row_per_category() {
        let mut context = ContextBreakdown {
            context_window: 1_000_000,
            categories: ContextCategories {
                messages: 36_600,
                system_tools: 24_900,
                mcp_tools: 18_500,
                system_prompt: 12_200,
                autocompact_buffer: 150_000,
                mcp_tools_deferred: 196_900,
                ..Default::default()
            },
            mcp_tools: (0..12)
                .map(|i| ContextItem {
                    name: format!("mail__tool{i}"),
                    tokens: 1_000 - i,
                    deferred: i == 0,
                })
                .collect(),
            memory_files: vec![ContextItem {
                name: "/p/AGENTS.md".into(),
                tokens: 120,
                deferred: false,
            }],
            last_call_input_tokens: Some(95_000),
            ..Default::default()
        };
        context.settle();
        let shown = text(&context_lines(&context, std::path::Path::new("/p"), false));
        for expected in [
            "Context  9% used  92.2K / 1M tokens",
            "Messages                     36.6K    3.7%",
            "System tools                 24.9K    2.5%",
            "Free space                  757.8K   75.8%",
            "MCP tools (deferred)        196.9K       \u{2014}",
            "MCP tools (12)",
            "mail__tool0",
            "  deferred",
            "\u{2026} 2 more (/context all)",
            "Memory files (1)\n    AGENTS.md",
        ] {
            assert!(shown.contains(expected), "{expected:?} in\n{shown}");
        }
        assert!(!shown.contains("mail__tool11"), "{shown}");
        assert!(!shown.contains("Since last update"), "none since: {shown}");
        context.categories.since_last_update = 4_200;
        context.settle();
        let since = text(&context_lines(&context, std::path::Path::new("/p"), false));
        assert!(
            since.contains("Since last update             4.2K"),
            "{since}"
        );
        let all = text(&context_lines(&context, std::path::Path::new("/p"), true));
        assert!(
            all.contains("mail__tool11") && !all.contains("more"),
            "{all}"
        );
    }
}
