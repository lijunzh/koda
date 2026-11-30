//! What `/archive` asks first, in Codex's words: "Archive this session?",
//! with "No, don't archive" first, so Enter alone archives nothing.

use super::dropdown::DropdownItem;

/// The question above the choices, Codex's.
pub const TITLE: &str = "Archive this session?";

/// One choice: archive, or go back to the session.
#[derive(Clone, Debug)]
pub struct ArchiveChoice {
    pub label: &'static str,
    pub description: &'static str,
    pub archive: bool,
}

impl DropdownItem for ArchiveChoice {
    fn label(&self) -> &str {
        self.label
    }
    fn description(&self) -> String {
        self.description.to_string()
    }
    fn matches_filter(&self, filter: &str) -> bool {
        self.label.to_lowercase().contains(&filter.to_lowercase())
    }
}

/// The choices, Codex's: don't, then do.
pub fn choices() -> Vec<ArchiveChoice> {
    vec![
        ArchiveChoice {
            label: "No, don't archive",
            description: "Return to the current session",
            archive: false,
        },
        ArchiveChoice {
            label: "Yes, archive",
            description: "Archive this session and quit; koda unarchive brings it back",
            archive: true,
        },
    ]
}

/// What the terminal says once the TUI has quit after `/archive`, in place
/// of how to resume: Codex's line, and how to bring the session back.
pub fn exit_message(session_id: &str) -> String {
    format!("\nSession archived: {session_id}\nBring it back with:\n  koda unarchive {session_id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_comes_first_so_enter_alone_keeps_the_session() {
        let choices = choices();
        assert!(!choices[0].archive);
        assert_eq!(choices[0].label, "No, don't archive");
        assert!(choices[1].archive);
    }

    #[test]
    fn the_exit_message_says_how_to_bring_it_back() {
        let said = exit_message("019a-abc");
        assert!(said.contains("Session archived: 019a-abc"));
        assert!(said.contains("koda unarchive 019a-abc"));
    }
}
