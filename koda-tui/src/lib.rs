//! # koda-tui
//!
//! The terminal interface of the `koda` command: the fullscreen TUI it
//! opens. `koda-cli` parses the command line and calls [`tui_app::run`];
//! the modules it shares with `koda exec` are public too. The TUI reaches
//! the engine only through `koda-client`.
//!
//! **User-facing documentation lives at <https://lijunzh.github.io/koda/>**

// koda requires Unix (macOS or Linux). The Bash tool uses `sh` which does
// not exist on Windows. Fail at compile time with a clear message.

#![cfg_attr(
    test,
    allow(
        clippy::string_slice,
        reason = "tests slice ASCII literals and output they build themselves"
    )
)]

#[cfg(not(unix))]
compile_error!(
    "koda requires a Unix-like operating system (macOS or Linux). \
     Windows is not supported. On Windows, use WSL2 instead: \
     https://learn.microsoft.com/windows/wsl"
);

pub(crate) mod ansi_parse;
pub(crate) mod approval_menu;
pub mod backend;
pub(crate) mod child_activity;
pub(crate) mod clipboard;
pub(crate) mod clipboard_image;
pub(crate) mod completer;
pub(crate) mod composer;
pub(crate) mod diff_render;
pub(crate) mod elicitation_form;
pub(crate) mod file_search;
pub(crate) mod fold_keys;
pub(crate) mod frame_requester;
pub(crate) mod held_back;
pub(crate) mod highlight;
pub(crate) mod hyperlink;
pub(crate) mod inference;
pub mod input;
pub(crate) mod input_history;
pub(crate) mod md_render;
pub(crate) mod mode;
pub(crate) mod mouse_select;
pub(crate) mod notifications;
pub mod panic_log;
pub mod protocol_text;
pub mod providers;
pub(crate) mod queued;
pub(crate) mod scroll_buffer;
pub mod session_id;
pub(crate) mod session_search;
pub(crate) mod startup;
#[cfg(test)]
mod test_tui;
pub(crate) mod theme;
pub(crate) mod tool_header;
pub(crate) mod tool_history;
pub(crate) mod tool_output_lines;
pub mod truncate;
pub mod tui_app;
pub(crate) mod tui_commands;
pub(crate) mod tui_context;
pub(crate) mod tui_output;
pub(crate) mod tui_render;
#[cfg(test)]
mod tui_tests;
pub(crate) mod tui_types;
pub(crate) mod tui_viewport;
pub(crate) mod tui_wizards;
pub mod updates;
pub mod user_config;
pub(crate) mod util;
pub(crate) mod widgets;
pub(crate) mod wrap_util;

/// What to do before a signal ends the TUI: the exit that follows runs no
/// destructors, so `koda-cli` registers here what must not outlive it (the
/// `--oss` server).
static SIGNAL_HOOKS: std::sync::OnceLock<SignalHooks> = std::sync::OnceLock::new();

/// What `koda-cli` does around the TUI's handling of SIGHUP, SIGINT and
/// SIGTERM.
pub struct SignalHooks {
    /// Run once the TUI handles them: whatever did until then stands down.
    pub taken: fn(),
    /// Run when one ends the TUI, after the terminal is restored and before
    /// the process exits.
    pub exit: fn(),
}

/// Set the hooks. Only the first call counts.
pub fn set_signal_hooks(hooks: SignalHooks) {
    let _ = SIGNAL_HOOKS.set(hooks);
}

pub(crate) fn signal_hooks() -> Option<&'static SignalHooks> {
    SIGNAL_HOOKS.get()
}
