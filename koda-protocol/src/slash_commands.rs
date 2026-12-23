//! The slash commands Koda's clients offer: one table for the TUI and the
//! desktop app, as Claude Code's terminal and desktop app run one set of
//! commands. A command means the same in every client; where a client
//! can't run it, the client says so, as Claude Code's desktop app answers
//! that a command "isn't available in this environment". Codex keeps a
//! separate set per client, and its protocol carries none; neither does
//! Koda's: the table is a file beside this one, read by the TUI through
//! [`slash_commands`] and by the desktop app's generated code
//! (`apps/desktop/scripts/gen-types.mjs`), as the side chat's words are.

use std::sync::LazyLock;

use serde::Deserialize;

/// One slash command.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SlashCommand {
    /// Its name, without the `/`.
    pub name: String,
    /// Other names that run it.
    #[serde(default)]
    pub aliases: Vec<String>,
    /// What it does, in words true in every client that runs it: no
    /// client's keys or panes.
    pub description: String,
    /// What may follow the name, as `[on | off]`.
    #[serde(default)]
    pub argument_hint: Option<String>,
    /// Whether Koda's TUI runs it. Without one, it does; a command only the
    /// desktop app has says `false`, as Claude Code's `/motion` runs only
    /// in its desktop app.
    #[serde(default = "yes")]
    pub terminal: bool,
    /// Whether the desktop app runs it.
    pub app: InApp,
}

fn yes() -> bool {
    true
}

/// Whether the desktop app runs a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InApp {
    /// It does.
    Yes,
    /// Not yet; it works in the TUI.
    Later,
    /// It is about the terminal, so only the TUI has it.
    No,
}

/// What `/init` asks the model, as Codex's `/init` and Claude Code's do:
/// write the project's instruction file for coding agents. A file beside
/// this one, so the desktop app's `/init` and its **Draft for me** send the
/// same words as the TUI's.
pub const INIT_PROMPT: &str = include_str!("init_prompt.txt");

static COMMANDS: LazyLock<Vec<SlashCommand>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("slash_commands.json"))
        .expect("slash_commands.json is a list of commands")
});

/// Every slash command, in the order the menus list them.
pub fn slash_commands() -> &'static [SlashCommand] {
    &COMMANDS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_table_reads_and_names_each_command_once() {
        let mut seen = HashSet::new();
        for command in slash_commands() {
            for name in std::iter::once(&command.name).chain(&command.aliases) {
                assert!(seen.insert(name.clone()), "/{name} is named twice");
                assert!(
                    !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '-'),
                    "/{name}"
                );
            }
            assert!(!command.description.is_empty(), "/{}", command.name);
            assert!(
                command.terminal || command.app == InApp::Yes,
                "/{} runs in no client",
                command.name
            );
        }
    }

    /// The manual's page on commands has every command and other name of
    /// one, and none that isn't here.
    #[test]
    fn the_manual_lists_every_command() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/src/commands.md");
        // A published crate has no manual beside it.
        let Ok(page) = std::fs::read_to_string(path) else {
            return;
        };
        let on_page: std::collections::BTreeSet<&str> = page
            .split('`')
            .filter_map(|code| code.strip_prefix('/')?.split(' ').next())
            .filter(|name| !name.is_empty())
            .collect();
        let known: std::collections::BTreeSet<&str> = slash_commands()
            .iter()
            .flat_map(|c| {
                std::iter::once(c.name.as_str()).chain(c.aliases.iter().map(String::as_str))
            })
            .collect();
        assert_eq!(on_page, known, "docs/src/commands.md and the command table");
    }
}
