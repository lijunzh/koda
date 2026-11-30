//! A side conversation: the TUI's `/side` and the desktop app's side chat,
//! as Codex's `/side` opens one. A client forks the session with
//! `ephemeral` and [`side_developer_instructions`] as its
//! `developer_instructions` (the user's own, from `config/read`, then these,
//! as Codex's client extends them), sends the boundary ahead of the first
//! question, and deletes the fork when the user is done with it. Codex
//! injects the boundary into the fork's history (`thread/inject_items`);
//! Koda has no such method, so it goes with the first question. Codex keeps the same two texts in
//! `context-fragments/src/side_conversation.rs` (read at `86581fdabe`).
//!
//! The texts are files beside this one, so the desktop app's generated
//! types carry the same words (`apps/desktop/scripts/gen-types.mjs`).

/// Codex's instructions for a side conversation, in Koda's terms: the
/// inherited history is reference only, no sub-agents, and nothing
/// changed unless the user asks for it there.
pub const SIDE_DEVELOPER_INSTRUCTIONS: &str = include_str!("side_instructions.txt");

/// Codex's boundary between the inherited history and the side
/// conversation, sent ahead of the first side question.
pub const SIDE_BOUNDARY: &str = include_str!("side_boundary.txt");

/// A side conversation's `developer_instructions`: the user's own, when
/// set, then Codex's side instructions, as Codex's
/// `SideConversationPolicy::instructions` extends them.
pub fn side_developer_instructions(existing: Option<&str>) -> String {
    match existing.map(str::trim) {
        Some(existing) if !existing.is_empty() => {
            format!("{existing}\n\n{SIDE_DEVELOPER_INSTRUCTIONS}")
        }
        _ => SIDE_DEVELOPER_INSTRUCTIONS.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_users_own_instructions_come_first() {
        assert_eq!(
            side_developer_instructions(None),
            SIDE_DEVELOPER_INSTRUCTIONS
        );
        assert_eq!(
            side_developer_instructions(Some("  ")),
            SIDE_DEVELOPER_INSTRUCTIONS
        );
        assert_eq!(
            side_developer_instructions(Some("Be brief.")),
            format!("Be brief.\n\n{SIDE_DEVELOPER_INSTRUCTIONS}")
        );
    }

    #[test]
    fn the_texts_are_whole_and_end_without_a_new_line() {
        assert!(SIDE_DEVELOPER_INSTRUCTIONS.starts_with("You are in a side conversation"));
        assert!(SIDE_BOUNDARY.starts_with("<side_conversation_boundary>"));
        assert!(SIDE_BOUNDARY.ends_with("</side_conversation_boundary>"));
        assert!(!SIDE_DEVELOPER_INSTRUCTIONS.ends_with('\n'));
    }
}
