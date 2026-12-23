//! Composer surface: textarea, paste-burst handling, text elements.
//!
//! This module is Koda's input box, a hybrid port of codex's composer
//! primitives (#1116, #1178). The textarea, paste-burst and key_hint
//! sub-modules are lifted from codex (Apache 2.0) with minor adaptation to
//! koda's crossterm/ratatui versions; text_element and wrapping are reduced
//! ports keeping only what the textarea needs. The keymap, the slash popup
//! and the history navigation are Koda's own.
//!
//! See #1116 for the full plan.

pub mod history_nav;
pub mod key_hint;
pub mod keymap;
pub mod paste_burst;
pub mod slash_popup;
pub mod text_element;
pub mod textarea;
pub mod wrapping;
