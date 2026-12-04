//! Slash-command popup: data, matching, and overlay rendering.
//!
//! Closes the loop opened by epic #1116 (composer port). Consolidates
//! everything that the user sees when they type `/` into one module:
//!
//! 1. **[`terminal_commands`]** — the commands of the table both clients
//!    share (`koda_protocol::slash_commands`) that the TUI runs.
//! 2. **`SlashCommand`** — the dropdown item type. Implements
//!    [`DropdownItem`](crate::widgets::dropdown::DropdownItem) so the
//!    generic dropdown widget can render and filter it.
//! 3. **`from_input`** — builds a [`DropdownState<SlashCommand>`] from the
//!    current composer input. Returns `None` if no commands match.
//! 4. **`build_menu_lines`** — renders a populated dropdown into the
//!    `Line<'static>` strip drawn above the textarea.
//! 5. **`next_match`** — pure cycling helper used by Tab-completion in
//!    [`crate::completer::InputCompleter`]. Stateful filter + idx live
//!    on the completer; this fn just answers "given filter `trimmed`,
//!    what are the candidate completions?".
//!
//! ## History
//!
//! - `SLASH_COMMANDS` lived in `completer.rs` since the original Tab-
//!   completion port.
//! - `SlashCommand` + `from_input` + `build_menu_lines` lived in
//!   `widgets/slash_menu.rs` since the slash auto-dropdown was added.
//! - Splitting them across two files made adding a new slash command
//!   a two-file edit and forced anyone debugging slash UX to grep
//!   across `completer/`, `widgets/`, and `tui_context/`. Now it's
//!   one module.
//!
//! See #1187 for the refactor RFC.

use crate::widgets::dropdown::{self, DropdownItem, DropdownState};
use koda_client::protocol::slash_commands::{SlashCommand as Def, slash_commands};
use ratatui::text::Line;

/// The shared table's commands the TUI runs, in its order.
pub fn terminal_commands() -> Vec<&'static Def> {
    slash_commands().iter().filter(|c| c.terminal).collect()
}

/// A command's description as the TUI shows it: with its other names.
pub fn described(command: &Def) -> String {
    if command.aliases.is_empty() {
        return command.description.clone();
    }
    let others: Vec<String> = command.aliases.iter().map(|a| format!("/{a}")).collect();
    format!("{} (also {})", command.description, others.join(", "))
}

// ── Dropdown overlay (used by the auto-popup) ──────────────────────────────

/// A slash command, in the shape the dropdown widget consumes. Enter runs
/// it as typed; a bare command that takes an argument does its no-argument
/// thing (`/goal` shows the goal), so the menu never stops to ask for one.
#[derive(Clone, Debug)]
pub struct SlashCommand {
    /// `/name`.
    pub command: String,
    pub description: String,
}

impl DropdownItem for SlashCommand {
    fn label(&self) -> &str {
        &self.command
    }
    fn description(&self) -> String {
        self.description.clone()
    }
    fn matches_filter(&self, filter: &str) -> bool {
        self.command.starts_with(filter)
    }
}

/// Build a slash menu dropdown from the command table and the current
/// composer input. Returns `None` if no commands match the filter.
///
/// Caller passes `commands` explicitly (rather than reading
/// [`terminal_commands`] directly) so tests can supply a deterministic
/// fixture without the real table.
pub fn from_input(commands: &[&Def], input: &str) -> Option<DropdownState<SlashCommand>> {
    let items: Vec<SlashCommand> = commands
        .iter()
        .map(|c| SlashCommand {
            command: format!("/{}", c.name),
            description: described(c),
        })
        .collect();
    let mut dd = DropdownState::new(items, "Commands");
    if dd.apply_filter(input) {
        Some(dd)
    } else {
        None
    }
}

/// Render a populated dropdown into the lines drawn above the textarea.
/// Delegates to the generic dropdown renderer — this exists as a thin
/// alias so callers don't need to know the dropdown internals.
pub fn build_menu_lines(state: &DropdownState<SlashCommand>) -> Vec<Line<'static>> {
    dropdown::build_dropdown_lines(state)
}

// ── Tab-completion matching (used by InputCompleter) ───────────────────────

/// Compute the slash-command completion candidates for a given partial
/// input. Pure function — no state, no I/O. Returned strings are the
/// full replacement text (e.g. `"/diff"`), suitable for direct insertion.
///
/// Matching rules:
/// - Prefix match (`cmd.starts_with(trimmed)`)
/// - Excludes the input itself if it's already a complete command (no
///   point in "completing" `/diff` to `/diff`)
///
/// Cycling state (idx, last-token-seen) is the caller's problem — see
/// [`crate::completer::InputCompleter::complete`] for how this slots
/// into Tab-cycling.
pub fn matches_for(trimmed: &str) -> Vec<String> {
    terminal_commands()
        .into_iter()
        .map(|c| format!("/{}", c.name))
        .filter(|cmd| cmd.starts_with(trimmed) && cmd != trimmed)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_commands() -> Vec<&'static Def> {
        ["agent", "compact", "diff", "exit", "expand", "model"]
            .into_iter()
            .map(|name| {
                &*Box::leak(Box::new(Def {
                    name: name.to_string(),
                    aliases: Vec::new(),
                    description: name.to_string(),
                    argument_hint: None,
                    terminal: true,
                    app: koda_client::protocol::slash_commands::InApp::Yes,
                }))
            })
            .collect()
    }

    // ── Dropdown construction ──

    #[test]
    fn from_input_all() {
        let state = from_input(&test_commands(), "/").unwrap();
        assert_eq!(state.filtered.len(), 6);
    }

    #[test]
    fn from_input_filtered() {
        let state = from_input(&test_commands(), "/m").unwrap();
        assert_eq!(state.filtered.len(), 1);
        assert_eq!(state.filtered[0].command, "/model");
    }

    #[test]
    fn from_input_no_match() {
        assert!(from_input(&test_commands(), "/z").is_none());
    }

    #[test]
    fn selected_command() {
        let state = from_input(&test_commands(), "/").unwrap();
        assert_eq!(state.selected_item().unwrap().command, "/agent");
    }

    // ── Tab-completion matching ──
    //
    // These use the real table (not test_commands) so the
    // assertions double as a smoke test that the production table still
    // contains the commands users expect.

    #[test]
    fn matches_for_unique_prefix_returns_one() {
        let m = matches_for("/dif");
        assert_eq!(m, vec!["/diff".to_string()]);
    }

    #[test]
    fn matches_for_complete_command_returns_none() {
        // "/diff" is already complete — completing it to itself is useless.
        let m = matches_for("/diff");
        assert!(
            !m.iter().any(|s| s == "/diff"),
            "self-completion must be filtered out"
        );
    }

    #[test]
    fn matches_for_no_match_returns_empty() {
        assert!(matches_for("/zzzznope").is_empty());
    }

    #[test]
    fn matches_for_ambiguous_prefix_returns_all_options() {
        // "/a" should match /agents (and any future /a* commands), but
        // nothing without the prefix.
        let m = matches_for("/a");
        assert!(m.iter().any(|s| s == "/agents"));
        assert!(
            m.iter().all(|s| s.starts_with("/a")),
            "matches must all share the queried prefix"
        );
    }

    #[test]
    fn aliases_show_in_the_description() {
        let new = terminal_commands()
            .into_iter()
            .find(|c| c.name == "new")
            .unwrap();
        assert!(
            described(new).ends_with("(also /clear)"),
            "{}",
            described(new)
        );
    }
}
