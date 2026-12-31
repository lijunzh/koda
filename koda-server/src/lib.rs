//! Koda's host: the server end of the client protocol. It owns the
//! database, builds each thread's agent, runs turns and answers the
//! requests a client sends, as Codex's `app-server` does.
//!
//! [`in_process`] runs it in the caller's process, the way
//! `koda_client::InProcessClient` (`koda exec`, the TUI with `--no-daemon`)
//! uses it; [`socket`] runs it as the server that the TUI and the desktop app
//! share, `koda serve`; [`stdio::serve`] runs it for a client on the other end
//! of a pipe, `koda serve --stdio`, as `codex app-server` serves stdio.
//!
//! [`events::EventProjector`] turns a thread's engine events into the
//! protocol's notifications; `koda exec --json` prints them.
//!
//! **Versioning:** published so that `cargo install koda-cli` builds. It
//! follows koda-cli's version, and its Rust API makes no semver promise of
//! its own: any release may change it. The Koda crates pin each other
//! exactly, so every koda-cli builds against the crates it shipped with.

#![cfg_attr(
    test,
    allow(
        clippy::string_slice,
        reason = "tests slice ASCII literals and output they build themselves"
    )
)]

mod background;
mod command_exec;
mod config_file;
#[cfg(unix)]
mod courier;
mod dictation;
pub mod events;
/// `feedback/save`: a report ZIP, as Codex writes one.
pub mod feedback;
mod fs_requests;
mod fs_watch;
mod fuzzy_file_search;
mod goal;
mod history;
mod host;
pub mod in_process;
mod jobs;
mod live_turn;
mod mac_apps;
mod mcp;
mod projects;
#[cfg(unix)]
pub mod scheduler;
mod settings;
mod skills;
#[cfg(unix)]
pub mod socket;
pub mod stdio;
mod thread;
mod thread_search;
mod thread_summary;
mod thread_text;
pub mod tool_summary;

use koda_state::db::Database;

pub use config_file::load_config;
pub use koda_config::ConfigFile;
pub use koda_protocol as protocol;

/// The input history Koda kept in its database before the TUI kept its own
/// file (`history.jsonl`, as Codex's TUI does), oldest first; empty when
/// there is none or it can't be read. A front end reads it once, to bring
/// it over. `home` is Koda's folder, as [`in_process::HostStart::home`].
pub async fn earlier_input_history(home: &std::path::Path) -> Vec<String> {
    match Database::init(home).await {
        Ok(db) => db.history_load().await.unwrap_or_default(),
        Err(e) => {
            tracing::warn!("couldn't read the earlier input history: {e:#}");
            Vec::new()
        }
    }
}
