//! TUI shared context — the mutable state struct for the event loop.
//!
//! ## Module layout
//!
//! - **mod.rs** — struct definition, constructor, lifecycle, command dispatch
//! - **events.rs** — keyboard, mouse, paste, clipboard, history input handling
//! - **menus.rs** — dropdown pickers, menu navigation, wizard state machines

mod agent_view;
pub(crate) mod background;
mod context;
mod events;
pub(crate) mod goal;
mod host_messages;
mod mcp;
mod memory;
mod menus;
mod plan;
mod reconnect;
mod requests;
pub(crate) mod review;
pub(crate) mod schedule;
pub(crate) mod settings;
pub(crate) mod side;
pub(crate) mod skills;
mod thread_cmds;

pub(crate) use host_messages::{next_host_event, turn_started};
pub(crate) use requests::{plain, types};

use crate::input;
use crate::scroll_buffer::ScrollBuffer;
use crate::tui_commands::{self, SlashAction};
use crate::tui_render::TuiRenderer;
use crate::tui_types::{MenuContent, PromptMode, ProviderWizard, Term, TuiState};
use crate::tui_viewport::{draw_viewport, init_terminal, restore_terminal};

use anyhow::Result;
use crossterm::event::{Event, EventStream, KeyCode, KeyModifiers};
use futures_util::StreamExt;
use koda_client::protocol::state::TrustMode;
use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};
use std::path::PathBuf;
use tokio::sync::mpsc;

use crate::composer::keymap::RuntimeKeymap;
use crate::composer::textarea::TextArea;

/// All mutable TUI state, extracted from `run()`'s local variables.
///
/// Methods are split across submodules by concern:
/// - **mod.rs** — lifecycle (new, draw, cleanup, event loop, dispatch)
/// - **events.rs** — keyboard, mouse, paste, clipboard, history
/// - **menus.rs** — dropdown pickers, menu navigation, wizards
pub(crate) struct TuiContext {
    // ── UI state ────────────────────────────────────────────
    pub terminal: Term,
    pub textarea: TextArea,
    /// The thread whose input box `textarea` is: Codex builds each
    /// thread's composer anew, so another thread's starts as
    /// `[tui] vim_mode_default` says ([`Self::input_box_for`]).
    pub(crate) input_thread: String,
    /// The input boxes of the sub-agents' threads shown this run, by the
    /// thread: going back to one gives its box back, as Codex keeps each
    /// agent's thread view.
    pub(crate) agent_vim: std::collections::HashMap<String, crate::composer::textarea::VimState>,
    pub renderer: TuiRenderer,
    pub scroll_buffer: ScrollBuffer,
    pub crossterm_events: crate::tui_types::Events,

    // ── Interaction state ─────────────────────────────────────
    pub tui_state: TuiState,
    pub menu: MenuContent,
    pub prompt_mode: PromptMode,
    pub provider_wizard: Option<ProviderWizard>,
    /// When the message in the input box was last worked on: a request waits
    /// until that has rested, so a letter meant for the message answers none.
    pub(crate) typed_at: Option<std::time::Instant>,
    /// The message a dialog took the input box from, back when it closes.
    pub(crate) set_aside: Option<String>,
    pub pending_approval_id: Option<koda_client::protocol::rpc::RequestId>,
    /// The host's requests waiting for the one on screen to be answered:
    /// several sub-agents may ask at once.
    pub queued_requests: std::collections::VecDeque<koda_client::protocol::ServerRequest>,

    // ── Control flow ──────────────────────────────────────────
    /// Text pasted into the input box as `[Pasted text #N]` markers.
    pub pastes: input::Pastes,
    /// Images pasted or dropped into the input box, each with its
    /// `[Image #N]` marker; sent with the prompt while the marker stays.
    pub pasted_images: Vec<(String, input::ImageData)>,
    /// Images attached this thread, so each marker's number is new.
    pub image_count: usize,
    pub pending_command: Option<String>,
    /// Messages queued with `Tab` during a turn, sent one per turn once the
    /// running one completes.
    pub(crate) queued: crate::queued::Queue,
    pub should_quit: bool,
    /// #1216: Ctrl+C-arm timestamp. When the user presses Ctrl+C at
    /// idle with nothing to interrupt (empty composer, no bg work),
    /// we *don't* exit immediately — that's a one-keystroke loss of
    /// thread state, easy to fat-finger. Instead we record the press
    /// here and show a hint; a second Ctrl+C within
    /// [`QUIT_ARM_WINDOW`] confirms exit. Reset on any other action.
    pub quit_armed_at: Option<std::time::Instant>,
    /// When Esc was pressed on an empty prompt with nothing open: a second
    /// within [`Self::rewind_window`] lists your prompts to rewind to, as
    /// in Claude Code. Reset by any other key.
    pub(crate) rewind_armed_at: Option<std::time::Instant>,
    /// How soon the second Esc must come: [`QUIT_ARM_WINDOW`], as for
    /// Ctrl+C. Tests widen it, so a slow runner can't split the two.
    pub(crate) rewind_window: std::time::Duration,
    /// When a prompt picked in the rewind list went back in the input box,
    /// or an Enter was last held off after one: an Enter within [`Self::refill_window`] is
    /// the one that picked the prompt, pressed twice or held, and doesn't
    /// send it.
    pub(crate) refilled_at: Option<std::time::Instant>,
    /// How long that is.
    pub(crate) refill_window: std::time::Duration,
    pub inference_start: Option<std::time::Instant>,
    /// Whether the working area shows the turn's plan under its status
    /// line; Ctrl+T hides and shows it, as Claude Code's task list.
    pub plan_shown: bool,
    /// How much of the context window is left, in percent, from the last
    /// `thread/tokenUsage/updated` (Codex's reading).
    pub context_left: u32,
    /// The context window the host reports when it differs from the
    /// config's, as after an overflow taught it the server's real one. The
    /// turn borrows `config`, so it is adopted after the turn
    /// (`post_turn_cleanup`).
    pub learned_context_window: Option<usize>,
    /// What was typed, oldest first, for Up and Down.
    pub history: Vec<String>,
    /// The pastes behind each history entry's markers, by entry.
    pub history_pastes: Vec<Vec<(String, String)>>,
    /// The images behind the entries typed in this run, by entry. The file
    /// keeps none, so an entry of an earlier run has none either.
    pub(crate) history_images: std::collections::HashMap<usize, Vec<(String, input::ImageData)>>,
    pub history_idx: Option<usize>,
    /// Where [`Self::history`] is kept: a file the TUI owns, as Codex's TUI
    /// keeps `history.jsonl`.
    pub input_history: crate::input_history::InputHistory,
    pub completer: crate::completer::InputCompleter,
    /// The files `@` mentions offer, found by the host.
    pub(crate) file_search: crate::file_search::FileSearch,
    /// What was said in the project's threads, for the `/resume` picker.
    pub(crate) thread_search: crate::thread_search::ThreadSearch,
    pub mouse_selection: Option<crate::mouse_select::Selection>,
    /// Y-coordinate of the history area top edge (for mouse mapping).
    pub history_area_y: u16,
    /// Height of the history area in rows.
    pub history_area_height: u16,

    /// Non-bracketed paste-burst detector (#1186). Buffers fast-typed
    /// runs that look like a paste from a terminal that doesn't emit
    /// bracketed-paste sequences (older terminals, some SSH setups,
    /// tmux without `set -g set-clipboard on`). When the burst flushes
    /// (via the idle-loop timer in [`TuiContext::run`]), the accumulated
    /// text is dropped into the textarea as a single insert — cheaper
    /// than re-rendering after every fast keystroke and avoids paste
    /// content being interpreted as a sequence of submits when newlines
    /// are involved.
    pub paste_burst: crate::composer::paste_burst::PasteBurst,

    // ── Thread state (shared references) ────────────────────
    /// What the thread runs with, as the host reports it.
    pub settings: koda_client::protocol::thread::ThreadSettings,
    /// The host's providers, for `/provider` and `/key`.
    pub providers: crate::providers::Providers,
    /// The skills a person can load with `$name`, for the `$` and `@`
    /// dropdowns. Skills are found when the thread starts.
    pub skills: Vec<koda_client::protocol::skills::SkillMetadata>,
    pub thread: TuiThread,
    /// Koda's host, in process: it runs the thread's turns.
    pub client: koda_client::InProcessClient,
    /// The host's messages a wait set aside, oldest first: every reader
    /// takes these before the client's next ([`host_messages`]).
    pub(crate) held: std::collections::VecDeque<koda_client::ServerEvent>,
    /// A turn running in the thread when the TUI opened it, on the
    /// shared server: followed before anything else.
    pub(crate) follow_first: Option<String>,
    /// The completer's model names are for settings since replaced.
    pub(crate) model_names_stale: bool,
    /// The thread open on the host. When a command has switched
    /// `thread.id`, the TUI then opens that one.
    pub(crate) host_thread: String,
    /// The thread the host closed as another client archived it, with
    /// `host_thread` empty from then on: the next prompt or a `/resume` of
    /// it opens it again, not every pass of the event loop.
    pub(crate) archived_in: String,
    /// The threads picker forks the thread picked rather than resuming
    /// it (`koda fork` without a thread).
    pub(crate) fork_on_pick: bool,
    /// The mode the flags gave for the thread picked from the list
    /// `koda resume` or `koda fork` opens, instead of its own. That list
    /// takes it; a pick that couldn't be opened gives it back, for the next
    /// one.
    pub(crate) mode_on_pick: Option<koda_client::protocol::state::TrustMode>,
    /// The mode the launch flags named (`--mode`, `-c mode=`): every
    /// thread a threads list opens later in this run goes on in it, as
    /// Codex applies its launch flags to each resume.
    pub(crate) launch_mode: Option<koda_client::protocol::state::TrustMode>,
    /// The mode the thread `/resume` or the list chose opens in, instead
    /// of its own: taken as the TUI opens it.
    pub(crate) resume_in: Option<koda_client::protocol::state::TrustMode>,
    /// The thread in `archived_in` was asked for again: opened at once,
    /// not with the next prompt.
    pub(crate) reopen_archived: bool,
    /// A mode switched while the connection was down was dropped on
    /// reconnecting: the prompt that reconnected waits in the input box, as
    /// Codex keeps it, for the user to check the mode first.
    pub(crate) mode_dropped: bool,
    /// The mode the host last reported the thread running in (its
    /// settings, as applied: a switch queued behind a running turn isn't in
    /// them yet). A reconnect says a mode it drops only when the TUI's is
    /// neither the server's nor this, as Codex compares with the permissions
    /// the server last confirmed: a switch the server never applied, not
    /// another window's.
    pub(crate) confirmed_mode: koda_client::protocol::state::TrustMode,
    /// The side conversation the TUI is in (`/side`), with the main
    /// thread it left.
    pub(crate) side: Option<side::SideState>,
    /// `/archive` put the thread away: the TUI quits saying so, with how
    /// to bring it back, rather than how to resume it.
    pub(crate) archived: bool,
    /// `/side` typed while a turn ran: its question and the turn left
    /// running.
    pub(crate) side_from_turn: Option<(String, String)>,
    /// A sub-agent opened from the panel while a turn ran: its row, and
    /// the turn to follow again on the way back.
    pub(crate) agent_from_turn: Option<(crate::child_activity::PanelTarget, String)>,
    /// Ctrl+C on an empty prompt in a side conversation: go back.
    pub(crate) leave_side_requested: bool,
    /// The thread's mode, as the host reports it.
    pub mode: TrustMode,
    /// The host's sandbox, from `state/read`: whether Auto is possible.
    pub sandbox: koda_client::protocol::state::SandboxState,
    pub project_root: PathBuf,
    /// Koda's first run here, which opens the provider picker: no config
    /// folder yet, and nothing on the command line chose the provider
    /// (`app.rs` has the rule).
    pub first_run: bool,

    /// Coalescing draw scheduler (#1138). Replaces the old per-iteration
    /// synchronous `terminal.draw()` calls in the inference hot loop.
    /// `frame_requester` is the producer side; clone freely. `draw_rx` is
    /// the consumer side and lives on the inference loop's select.
    pub frame_requester: crate::frame_requester::FrameRequester,
    pub draw_rx: crate::frame_requester::DrawNotifyRx,

    /// What the activity overlay above the status bar shows (#1210): the
    /// turn's sub-agents, from its `ChildTaskUpdate` and
    /// `ChildAgentActivity` events, and the background processes, from
    /// `thread/backgroundTerminals/list`. See
    /// [`crate::child_activity::ChildActivityTracker`].
    pub child_activity: crate::child_activity::ChildActivityTracker,
    /// The thread's MCP servers as the host reports them, for the status
    /// bar.
    pub(crate) mcp: mcp::McpView,
    /// The MCP view is for a thread no longer open: list again.
    pub(crate) mcp_stale: bool,
    /// The commands held back that Ctrl+X can still allow.
    pub(crate) held_back: crate::held_back::Offered,
    /// The thread's goal as the host last reported it.
    pub(crate) goal: Option<koda_client::protocol::goal::Goal>,
    /// Where the host is, for reconnecting to it.
    pub(crate) backend: crate::backend::Backend,
    /// The connection to the shared server is lost and reconnecting gave
    /// up: the next prompt tries again first.
    pub(crate) offline: bool,
    /// A turn was running when the connection was lost: said once the TUI
    /// is back, if the server didn't keep it.
    pub(crate) turn_cut: bool,
    /// The newer Koda the server said it is making way for
    /// (`serve/updating`): this window can't go on with it, so once the
    /// server goes it says to start koda again rather than reconnecting.
    pub(crate) updated_to: Option<String>,
}

/// The TUI's view of its thread. The host owns the thread and runs its
/// turns; the TUI keeps what it still reads and writes directly while idle
/// (history, `/compact`, resume, titles), as the 5c plan settled.
#[derive(Clone)]
pub struct TuiThread {
    /// The open thread's id. A command that switches threads changes it,
    /// and the TUI then opens that thread on the host.
    pub id: String,
    /// The instruction files the host loaded for it, in order, as of its
    /// opening (`instructionSources`), for `/memory`.
    pub instruction_sources: Vec<String>,
}

/// Open thread `resume`, or a new one, on the host, with what `named`
/// gives; the host fills in the rest (the saved choice, or a resumed
/// thread's own). A resumed thread comes with its earlier turns. Returns
/// the mode it opened in, too.
pub(crate) async fn open_host_thread(
    client: &koda_client::InProcessClient,
    resume: Option<String>,
    named: &settings::Named,
) -> Result<(
    TuiThread,
    Vec<koda_client::protocol::turn::Turn>,
    Option<Box<koda_client::protocol::thread::ThreadSettings>>,
)> {
    use koda_client::protocol::methods;
    use koda_client::protocol::thread::{ThreadResumeParams, ThreadStartParams};
    // This client's folder: on the shared server, the server's own is
    // another's. The run's `-c` values keep a run in-process.
    let cwd = Some(client.project_root().display().to_string());
    let opened = match resume {
        // Codex's `thread/resume`: the thread keeps its provider.
        Some(thread_id) => client
            .request::<methods::ThreadResume>(ThreadResumeParams {
                thread_id,
                base_url: named.base_url.clone(),
                model: named.model.clone(),
                cwd,
                config: settings::mode_config(named.mode),
                ..Default::default()
            })
            .await
            .map(|resumed| resumed.thread),
        None => client
            .request::<methods::ThreadStart>(ThreadStartParams {
                model_provider: named.provider.clone(),
                base_url: named.base_url.clone(),
                model: named.model.clone(),
                cwd,
                ..Default::default()
            })
            .await
            .map(|started| started.thread),
    };
    let thread = opened.map_err(|e| anyhow::anyhow!("{}", opening_refused(e)))?;
    let instruction_sources = thread.instruction_sources.unwrap_or_default();
    Ok((
        TuiThread {
            id: thread.id,
            instruction_sources,
        },
        thread.turns,
        thread.settings,
    ))
}

/// Why the host didn't open a thread, in words for the person: a thread
/// another Koda process writes is said as Codex's TUI says it ("open in
/// another app"), with what to do.
fn opening_refused(e: koda_client::RequestError) -> String {
    match e {
        koda_client::RequestError::Server { error, .. }
            if koda_state::writer_lock::is_active_writer(&error.message) =>
        {
            format!(
                "This thread is open in another Koda process: the background server, which \
                 keeps a thread for a minute after its TUI closes, a `koda exec` run, or a \
                 TUI started with --no-daemon or --oss. Wait a minute or close it there, then \
                 try again. ({})",
                error.message
            )
        }
        other => other.to_string(),
    }
}

/// Fork thread `source` on the host (`thread/fork`) and open the copy,
/// for `koda fork`, as [`open_host_thread`] opens one, with what `named`
/// gives over the source's own, as `codex fork` takes `-m`.
pub(crate) async fn fork_host_thread(
    client: &koda_client::InProcessClient,
    source: &str,
    named: &settings::Named,
) -> Result<(
    TuiThread,
    Vec<koda_client::protocol::turn::Turn>,
    Option<Box<koda_client::protocol::thread::ThreadSettings>>,
)> {
    use koda_client::protocol::{methods, thread::ThreadForkParams};
    let forked = client
        .request::<methods::ThreadFork>(ThreadForkParams {
            thread_id: source.to_string(),
            approval_policy: None,
            model_provider: named.provider.clone(),
            base_url: named.base_url.clone(),
            model: named.model.clone(),
            // This client's folder: on the shared server, the server's own
            // is another's. The run's `-c` values keep a run in-process.
            cwd: Some(client.project_root().display().to_string()),
            config: settings::mode_config(named.mode),
            ..Default::default()
        })
        .await
        .map_err(|e| anyhow::anyhow!("couldn't fork thread {source}: {e}"))?;
    let instruction_sources = forked.thread.instruction_sources.unwrap_or_default();
    Ok((
        TuiThread {
            id: forked.thread.id,
            instruction_sources,
        },
        forked.thread.turns,
        forked.thread.settings,
    ))
}

/// Draw `turns`, a thread's earlier turns, through the live renderer, and
/// say so if the last was interrupted.
pub(crate) fn replay_turns(
    renderer: &mut TuiRenderer,
    turns: &[koda_client::protocol::turn::Turn],
    buffer: &mut ScrollBuffer,
) {
    use koda_client::protocol::item::Item;
    use koda_client::protocol::turn::TurnStatus;
    for turn in turns {
        renderer.replay_turn(turn, buffer);
    }
    let Some(last) = turns.last() else {
        return;
    };
    // Between the earlier turns and the new ones.
    buffer.push_lines([
        ratatui::text::Line::default(),
        ratatui::text::Line::styled(
            "  \u{2500}\u{2500}\u{2500} thread resumed \u{2500}\u{2500}\u{2500}",
            crate::tui_output::DIM,
        ),
        ratatui::text::Line::default(),
    ]);
    if last.status == TurnStatus::Interrupted {
        // Its prompt when nothing came of it; nothing when something did.
        let unanswered = match last.items.as_slice() {
            [only] => match &only.item {
                Item::UserMessage { content, .. } => {
                    Some(koda_client::protocol::turn::shown_of(content))
                }
                _ => None,
            },
            _ => None,
        };
        buffer.push_lines(crate::tui_output::interrupted_turn_banner(
            unanswered.as_deref(),
        ));
    }
}

/// Draw thread `thread_id`'s earlier turns, read with `thread/read`, as
/// `/resume` and the threads picker switch to it; as Codex's picker
/// replays the thread it opens.
pub(crate) async fn show_earlier_turns(
    client: &koda_client::InProcessClient,
    thread_id: &str,
    renderer: &mut TuiRenderer,
    buffer: &mut ScrollBuffer,
) {
    use koda_client::protocol::{methods, thread::ThreadReadParams};
    // Another thread's replies, for `/copy`, come with its turns.
    renderer.forget_replies();
    let read = client
        .request::<methods::ThreadRead>(ThreadReadParams {
            thread_id: thread_id.to_string(),
            include_turns: true,
        })
        .await;
    match read {
        Ok(read) => replay_turns(renderer, &read.thread.turns, buffer),
        Err(e) => {
            crate::tui_output::warn_msg(buffer, format!("Couldn't read its earlier turns: {e}"))
        }
    }
}

/// What a turn starts with, and what to give back if it can't start.
pub(crate) struct TurnInput {
    /// The message: the prompt as typed, with pastes.
    pub message: String,
    pub images: Vec<crate::input::ImageData>,
    /// The paths mentioned with `@`, which the host reads.
    pub mentions: Vec<String>,
    /// What the user typed, and the pastes behind its markers, for the
    /// input box.
    pub typed: String,
    pub pastes: Vec<(String, String)>,
    /// The pasted images and their markers, for the input box too.
    pub pasted_images: Vec<(String, crate::input::ImageData)>,
}

/// What a turn on the host does.
pub(crate) enum TurnRequest {
    /// Answer a prompt.
    Prompt(TurnInput),
    /// Compact the thread (`/compact`), with the command as typed.
    Compact(crate::queued::QueuedMessage),
    /// Review the changes (`/review`), with the command as typed.
    Review(
        koda_client::protocol::review::ReviewTarget,
        crate::queued::QueuedMessage,
    ),
    /// Follow a turn already running, as after a side conversation, with
    /// the requests it made meanwhile.
    Watch {
        turn_id: String,
        waiting: Vec<koda_client::ServerEvent>,
    },
}

/// Outcome of dispatching a single command.
pub(crate) enum CommandOutcome {
    /// No input was available to dispatch.
    NoInput,
    /// Command was fully handled (slash command, dropdown opened, etc.).
    Handled,
    /// Non-slash input — ready to start an inference turn.
    StartInference(TurnInput),
    /// `/compact`: the host compacts the thread as a turn.
    Compact,
    /// `/review`: the host reviews this as a turn.
    Review(koda_client::protocol::review::ReviewTarget),
    /// /quit was invoked.
    Quit,
}

/// The host's warnings so far (an assumed context window, the config's) for
/// the banner, and the other events it has sent, held for the idle loop.
fn drain_startup_events(
    client: &mut koda_client::InProcessClient,
) -> (
    std::collections::VecDeque<koda_client::ServerEvent>,
    Vec<String>,
) {
    let mut held = std::collections::VecDeque::new();
    let mut host_warnings = Vec::new();
    while let Some(message) = client.try_next_event() {
        use koda_client::protocol::ServerNotification;
        match message {
            koda_client::ServerEvent::Notification(ServerNotification::Warning(w)) => {
                host_warnings.push(w.message);
            }
            koda_client::ServerEvent::Notification(ServerNotification::ConfigWarning(w)) => {
                host_warnings.push(w.summary)
            }
            other => held.push_back(other),
        }
    }
    (held, host_warnings)
}

/// What the banner shows at start-up: the thread's settings, the host's
/// warnings, the backend's note and a newer version, if one is out.
async fn startup_banner(
    client: &mut koda_client::InProcessClient,
    thread_settings: &koda_client::protocol::thread::ThreadSettings,
    providers: &crate::providers::Providers,
    backend_note: Option<String>,
    project_root: &std::path::Path,
    version_check: tokio::task::JoinHandle<Option<String>>,
) -> (
    std::collections::VecDeque<koda_client::ServerEvent>,
    Vec<ratatui::text::Line<'static>>,
) {
    let (held, host_warnings) = drain_startup_events(client);
    let mut startup_lines = crate::startup::collect_startup_lines(thread_settings, providers);
    for warning in host_warnings {
        startup_lines.push(crate::startup::warning_line(warning));
    }
    if let Some(note) = backend_note {
        startup_lines.push(crate::startup::warning_line(note));
    }
    startup_lines.extend(crate::startup::home_dir_warning_lines(project_root));
    if let Ok(Some(latest)) = version_check.await
        && let Some((current, latest)) = crate::updates::update_available(&latest)
    {
        startup_lines.extend(crate::startup::update_notice_lines(current, &latest));
    }
    (held, startup_lines)
}

/// The terminal and its event stream: the real ones, or a test's screen.
fn open_terminal(io: crate::tui_types::TuiIo) -> Result<(Term, crate::tui_types::Events)> {
    Ok(match io {
        crate::tui_types::TuiIo::Terminal => (init_terminal()?, Box::pin(EventStream::new())),
        #[cfg(test)]
        crate::tui_types::TuiIo::Test { screen, events } => (
            ratatui::Terminal::with_options(
                crate::tui_types::Screen::Test(screen),
                ratatui::TerminalOptions {
                    viewport: ratatui::Viewport::Fullscreen,
                },
            )?,
            events,
        ),
    })
}

/// The scroll buffer at start-up: the view the config names, the banner, and
/// a resumed thread's earlier turns.
fn startup_scroll_buffer(
    startup_lines: Vec<ratatui::text::Line<'static>>,
    renderer: &mut TuiRenderer,
    earlier_turns: &[koda_client::protocol::turn::Turn],
) -> ScrollBuffer {
    let mut scroll_buffer = ScrollBuffer::new(2500);
    // The view the file names, as Claude Code's `viewMode`.
    match crate::user_config::tui().view_mode.unwrap_or_default() {
        koda_config::ViewMode::Default => {}
        koda_config::ViewMode::Verbose => scroll_buffer.set_full(true),
        koda_config::ViewMode::Focus => scroll_buffer.set_turns_folded(true),
    }
    scroll_buffer.push_lines(startup_lines);
    // A resumed thread's earlier turns, drawn as they were live, as
    // Codex's TUI replays a resumed thread.
    replay_turns(renderer, earlier_turns, &mut scroll_buffer);
    scroll_buffer
}

/// The input history file, with what Koda kept in its database before the first time.
async fn load_input_history(
    home: &std::path::Path,
) -> (
    crate::input_history::InputHistory,
    Vec<(String, Vec<(String, String)>)>,
) {
    // Input history is the TUI's own file. The first time, what Koda kept
    // in its database before comes over.
    let input_history = crate::input_history::InputHistory::in_dir(home);
    if !input_history.exists() {
        let earlier = koda_client::earlier_input_history(home).await;
        if let Err(e) = input_history.import(earlier) {
            tracing::warn!("couldn't bring the input history over: {e}");
        }
    }
    let history = input_history.load_entries();
    (input_history, history)
}

/// What opening the host's thread gives the TUI to start from.
struct HostStart {
    client: koda_client::InProcessClient,
    backend_note: Option<String>,
    providers: crate::providers::Providers,
    named: settings::Named,
    thread: TuiThread,
    earlier_turns: Vec<koda_client::protocol::turn::Turn>,
    thread_settings: koda_client::protocol::thread::ThreadSettings,
    follow_first: Option<String>,
    skills: Vec<koda_client::protocol::skills::SkillMetadata>,
    sandbox: koda_client::protocol::state::SandboxState,
}

/// Connect to the host, and start, resume or fork the thread on it.
async fn start_host_thread(
    project_root: &std::path::Path,
    named: settings::Named,
    resume: Option<crate::thread_id::Resume>,
    fork: bool,
    backend: &crate::backend::Backend,
    home: &std::path::Path,
) -> Result<HostStart> {
    // Koda's host runs the thread's turns and builds each thread's
    // agent (its tools, MCP servers and prompt); the TUI is its client,
    // on the shared server or in this process.
    let (client, backend_note) = crate::backend::client(backend, project_root, home).await?;
    // `named` is what the flags gave, and nothing else: the host fills
    // in the rest from the saved choice for a new thread, or a resumed
    // one's own. A provider goes by its id.
    let providers = crate::providers::Providers::fetch(&client).await;
    let mut named = named;
    if let Some(typed) = named.provider.take() {
        named.provider = Some(providers.id_for(&typed));
    }
    // A mistyped id (once, a llama-server pid) used to run a thread
    // that didn't exist; now it stops the start.
    let resume = match &resume {
        Some(resume) => Some(crate::thread_id::resolve_target(&client, resume).await?),
        None => None,
    };
    // `koda fork` opens a copy of it instead.
    let (thread, earlier_turns, thread_settings) = match resume {
        Some(source) if fork => fork_host_thread(&client, &source, &named).await?,
        resume => open_host_thread(&client, resume, &named).await?,
    };
    // What the thread runs with, which the host decided: the saved
    // choice, a resumed thread's own, or the flags, with the mode after
    // the host's rule (Auto needs the sandbox). The TUI mirrors it; a
    // turn running there changes nothing about it.
    let thread_settings = *thread_settings
        .ok_or_else(|| anyhow::anyhow!("Koda's host didn't say what the thread runs with"))?;
    // On the shared server, a turn may be running in it: followed first.
    let follow_first = earlier_turns
        .last()
        .filter(|turn| turn.status == koda_client::protocol::turn::TurnStatus::InProgress)
        .map(|turn| turn.id.clone());
    let skills = skills::user_skills(&client.request_handle(), project_root).await;

    let sandbox = client
        .request::<koda_client::protocol::methods::StateRead>(
            koda_client::protocol::state::StateReadParams {},
        )
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .sandbox;
    Ok(HostStart {
        client,
        backend_note,
        providers,
        named,
        thread,
        earlier_turns,
        thread_settings,
        follow_first,
        skills,
        sandbox,
    })
}

/// A model alias picks its own provider, so it skips onboarding too: the
/// thread says it chose by one.
fn chose_by_alias(
    named: &settings::Named,
    thread_settings: &koda_client::protocol::thread::ThreadSettings,
) -> bool {
    named.model.is_some() && thread_settings.alias == named.model
}

/// Onboarding opens the provider picker on the first run.
fn onboarding_menu(first_run: bool, providers: &crate::providers::Providers) -> MenuContent {
    if first_run {
        // Onboarding: auto-open provider dropdown
        // (emit_above happens after terminal is created below)
        let items = menus::provider_items(providers, false);
        return MenuContent::Provider(crate::widgets::dropdown::DropdownState::new(
            items,
            "Choose your LLM provider",
        ));
    }
    MenuContent::None
}

/// The renderer for the thread's model, in the project's folder.
fn new_renderer(
    thread_settings: &koda_client::protocol::thread::ThreadSettings,
    project_root: &std::path::Path,
) -> TuiRenderer {
    let mut renderer = TuiRenderer::new();
    renderer.model = thread_settings.model.clone();
    renderer.root = project_root.to_path_buf();
    renderer
}

/// The composer textarea, with the default keymap.
fn new_composer_textarea() -> TextArea {
    // Composer textarea (codex `bottom_pane::textarea` port; #1178 PR 2).
    // No cursor/style/placeholder configuration here — codex's textarea
    // owns its own cursor styling (block in vim normal, bar in insert)
    // and koda renders the empty-state "Type a message..." hint outside
    // the textarea in `tui_viewport::draw_viewport` so we don't depend on
    // ratatui-textarea's placeholder feature (codex doesn't have an
    // equivalent at the textarea level).
    //
    // Keymap (PR 3): construct defaults and hand them to the textarea so
    // its internal `input(key)` dispatcher routes to the editor / vim /
    // vim-operator handlers correctly. The textarea owns its own clone of
    // the keymap from this point on; TuiContext does not need to keep a
    // copy. Future PRs that need the keymap (e.g. the key-hint footer)
    // can either ask the textarea for it or rebuild defaults on the fly.
    let mut textarea = TextArea::new();
    textarea.set_keymap_bindings(&RuntimeKeymap::defaults());
    start_vim_mode(&mut textarea);
    textarea
}

impl TuiContext {
    /// The input box for thread `id`: as `[tui] vim_mode_default` starts
    /// it when it is another thread's, as Codex builds each thread's
    /// composer anew; as it was when it is the same thread's, opened again.
    pub(crate) fn input_box_for(&mut self, id: &str) {
        if self.input_thread != id {
            start_vim_mode(&mut self.textarea);
            self.input_thread = id.to_string();
        }
    }
}

/// The input box's vim editing as a thread starts, as Codex's composer
/// takes `tui.vim_mode_default`: on in Insert mode when the config says so,
/// off otherwise, whatever `/vim` made it in the thread before.
pub(crate) fn start_vim_mode(textarea: &mut TextArea) {
    textarea.restore_vim_state(starting_vim_state());
}

/// The vim editing a thread's input box starts with: `[tui]
/// vim_mode_default`, read again each time, so an edit to the file applies
/// to the next thread.
pub(crate) fn starting_vim_state() -> crate::composer::textarea::VimState {
    crate::composer::textarea::VimState::starting(
        crate::user_config::tui().vim_mode_default.unwrap_or(false),
    )
}

/// The host's file and thread search, and the completer that uses the first.
fn host_searches(
    client: &koda_client::InProcessClient,
    project_root: &std::path::Path,
    frame_requester: &crate::frame_requester::FrameRequester,
) -> (
    crate::file_search::FileSearch,
    crate::completer::InputCompleter,
    crate::thread_search::ThreadSearch,
) {
    // `@` mentions' files, found by the host; an answer wakes the loop
    // so the dropdown shows it.
    let file_search = crate::file_search::FileSearch::new(client.request_handle(), project_root)
        .waking(frame_requester.clone());
    let completer = crate::completer::InputCompleter::with_file_search(file_search.clone());
    let thread_search = crate::thread_search::ThreadSearch::new(
        client.request_handle(),
        client.project_root(),
        frame_requester.clone(),
    );
    (file_search, completer, thread_search)
}

impl TuiContext {
    /// Initialize all TUI state. Call before entering the event loop.
    ///
    /// This handles provider setup, auto-detection, terminal init,
    /// onboarding, and everything that `run()` used to do before `loop {`.
    // One more than clippy's seven: `io` is the terminal or a test's screen.
    #[allow(clippy::too_many_arguments)]
    pub async fn new(
        project_root: PathBuf,
        named: settings::Named,
        resume: Option<crate::thread_id::Resume>,
        fork: bool,
        version_check: tokio::task::JoinHandle<Option<String>>,
        first_run: bool,
        backend: crate::backend::Backend,
        io: crate::tui_types::TuiIo,
    ) -> Result<Self> {
        let home = koda_config::config_dir()?;
        let (input_history, history) = load_input_history(&home).await;

        let HostStart {
            mut client,
            backend_note,
            providers,
            named,
            thread,
            earlier_turns,
            thread_settings,
            follow_first,
            skills,
            sandbox,
        } = start_host_thread(&project_root, named, resume, fork, &backend, &home).await?;
        let initial_mode = thread_settings.mode;

        // The host's warnings so far (an assumed context window, the
        // config's) go in the banner; the rest of what it has sent is the
        // idle loop's, and so is what comes later.
        // Flags are for this run only, as Codex's are: only `/model` and
        // `/provider` save a choice into config.toml.
        let (held, startup_lines) = startup_banner(
            &mut client,
            &thread_settings,
            &providers,
            backend_note,
            &project_root,
            version_check,
        )
        .await;

        // Terminal + textarea
        let (terminal, crossterm_events) = open_terminal(io)?;

        let textarea = new_composer_textarea();

        let mut renderer = new_renderer(&thread_settings, &project_root);

        let first_run = first_run && !chose_by_alias(&named, &thread_settings);

        // Spawn the coalescing draw scheduler (#1138). The inference loop's
        // select consumes from `draw_rx`; everywhere else holds clones of
        // `frame_requester` to fire-and-forget redraw requests.
        let (frame_requester, draw_rx) = crate::frame_requester::spawn_frame_scheduler();
        let (file_search, completer, thread_search) =
            host_searches(&client, &project_root, &frame_requester);

        let scroll_buffer = startup_scroll_buffer(startup_lines, &mut renderer, &earlier_turns);

        let mut ctx = Self {
            terminal,
            textarea,
            renderer,
            scroll_buffer,
            crossterm_events,
            tui_state: TuiState::Idle,
            menu: onboarding_menu(first_run, &providers),
            prompt_mode: PromptMode::Chat,
            provider_wizard: None,
            typed_at: None,
            set_aside: None,
            pending_approval_id: None,
            queued_requests: Default::default(),
            pastes: input::Pastes::default(),
            pasted_images: Vec::new(),
            image_count: 0,
            pending_command: None,
            queued: Default::default(),
            should_quit: false,
            quit_armed_at: None,
            rewind_armed_at: None,
            rewind_window: events::QUIT_ARM_WINDOW,
            refilled_at: None,
            refill_window: events::REFILL_WINDOW,
            inference_start: None,
            plan_shown: true,
            context_left: 100,
            learned_context_window: None,
            history: history.iter().map(|(text, _)| text.clone()).collect(),
            history_pastes: history.into_iter().map(|(_, pastes)| pastes).collect(),
            history_images: Default::default(),
            input_history,
            history_idx: None,
            completer,
            file_search,
            thread_search,
            mouse_selection: None,
            history_area_y: 0,
            history_area_height: 0,
            paste_burst: crate::composer::paste_burst::PasteBurst::default(),
            settings: thread_settings,
            providers,
            skills,
            host_thread: thread.id.clone(),
            archived_in: String::new(),
            fork_on_pick: false,
            mode_on_pick: None,
            launch_mode: named.mode,
            resume_in: None,
            reopen_archived: false,
            mode_dropped: false,
            confirmed_mode: initial_mode,
            side: None,
            archived: false,
            side_from_turn: None,
            agent_from_turn: None,
            leave_side_requested: false,
            input_thread: thread.id.clone(),
            agent_vim: Default::default(),
            thread,
            client,
            held,
            follow_first,
            model_names_stale: false,
            mode: initial_mode,
            sandbox,
            project_root,
            first_run,
            frame_requester,
            draw_rx,
            child_activity: crate::child_activity::ChildActivityTracker::default(),
            mcp: mcp::McpView::default(),
            mcp_stale: true,
            goal: None,
            held_back: Default::default(),
            backend,
            offline: false,
            turn_cut: false,
            updated_to: None,
        };
        ctx.refresh_model_names().await;
        Ok(ctx)
    }

    /// The completer's model names, from `model/list` for the thread's
    /// provider: the host's list, aliases and ids, as `/model` offers them.
    pub(crate) async fn refresh_model_names(&mut self) {
        let models = self
            .list_models(
                &self.settings.model_provider.clone(),
                &self.settings.base_url.clone(),
            )
            .await;
        let mut names: Vec<String> = Vec::new();
        for model in models {
            if let Some(alias) = model.alias {
                names.push(alias);
            }
            names.push(model.id);
        }
        names.dedup();
        self.completer.set_model_names(names);
    }

    /// Draw the fullscreen viewport.
    pub fn draw(&mut self) -> Result<()> {
        tracing::debug!(
            target: "koda_cli::diag::child_activity",
            stage = "draw",
            "TuiContext::draw() invoked"
        );
        // Clamp scroll offset to valid bounds before rendering.
        // Necessary after terminal resize changes wrapping math.
        // Use history panel height, not full terminal height — otherwise
        // max_offset is too small and scrolling up re-engages sticky.
        let (w, _) = self.term_dims();
        let vh = (self.history_area_height as usize).max(1);
        self.scroll_buffer.clamp_offset(w, vh);

        let mode = self.mode;
        let ctx = self.context_left;
        let tui_state = self.tui_state;
        let prompt_mode = &self.prompt_mode;
        let elapsed = self
            .inference_start
            .map(|s| s.elapsed().as_secs())
            .unwrap_or(0);
        let menu = &self.menu;
        let scroll_buffer = &self.scroll_buffer;
        let textarea = &self.textarea;
        let settings = &self.settings;
        let selection = self.mouse_selection.as_ref();
        let mcp_info = self.mcp.status_bar();
        let project_root = self.project_root.clone();
        // #1210: the overlay above the status bar shows the turn's
        // sub-agents and the thread's background processes, and what
        // stops them.
        let (child_activity_rows, child_activity_total) = self.child_activity.build_rows();
        let child_activity_hint = self.child_activity.hint();
        let side = self.side_placeholder();

        let mut history_rect = None;
        if let Err(e) = self.terminal.draw(|f| {
            history_rect = Some(draw_viewport(
                f,
                textarea,
                &settings.model,
                mode,
                self.sandbox.available,
                ctx,
                tui_state,
                prompt_mode,
                elapsed,
                menu,
                scroll_buffer,
                selection,
                mcp_info,
                &project_root,
                &child_activity_rows,
                child_activity_total,
                child_activity_hint,
                side,
                &[],
            ));
        }) {
            tracing::debug!("draw skipped: {e}");
        }
        if let Some(rect) = history_rect {
            self.history_area_y = rect.y;
            self.history_area_height = rect.height;
        }
        // #1354: self-perpetuating draw loop. While any non-terminal
        // bg agent or process exists, schedule the next frame ~1 s out
        // so the age column ticks and the activity pill stays live
        // even when the user is idle and no engine events are
        // arriving. `child_activity_total` is already filtered to
        // non-terminal entries by `ChildActivityTracker::build_rows`,
        // so the ticker auto-stops the moment work drains.
        if child_activity_total > 0 {
            self.frame_requester
                .schedule_frame_in(std::time::Duration::from_secs(1));
        }
        Ok(())
    }

    /// Push a message line into the scroll buffer.
    pub fn emit(&mut self, line: Line<'static>) {
        self.scroll_buffer.push(line);
    }

    /// Clean up terminal and print exit info.
    pub async fn cleanup(&mut self) {
        restore_terminal(&mut self.terminal);
        self.close_side().await;
        if self.archived {
            println!(
                "{}",
                crate::widgets::archive_menu::exit_message(&self.thread.id)
            );
        } else {
            crate::startup::print_resume_hint(&self.thread.id);
        }
    }

    /// The main event loop.
    pub async fn run_event_loop(
        &mut self,
        cmd_tx: &mpsc::Sender<crate::inference::TurnCommand>,
        cmd_rx: &mut mpsc::Receiver<crate::inference::TurnCommand>,
    ) -> Result<()> {
        loop {
            if self.should_quit {
                break;
            }
            self.open_resumed_thread().await;
            if self.mcp_stale {
                self.refresh_mcp().await;
            }
            if std::mem::take(&mut self.model_names_stale) {
                self.refresh_model_names().await;
            }
            // Once for a thread the TUI has just come to; its `changed`
            // notifications keep the overlay current from then on.
            self.list_background_once().await;

            if self.follow_other_turn(cmd_tx, cmd_rx).await? {
                continue;
            }
            if self.run_pending_command(cmd_tx, cmd_rx).await? {
                continue;
            }
            self.wait_idle(cmd_tx, cmd_rx).await?;
        }
        Ok(())
    }

    /// A turn to follow before the idle loop goes on: one running when the TUI
    /// opened the thread, the way back from a side conversation, a sub-agent
    /// opened from the panel, or a side question. True when one ran.
    async fn follow_other_turn(
        &mut self,
        cmd_tx: &mpsc::Sender<crate::inference::TurnCommand>,
        cmd_rx: &mut mpsc::Receiver<crate::inference::TurnCommand>,
    ) -> Result<bool> {
        // ── A turn running in the thread when the TUI opened it ──
        if let Some(turn_id) = self.follow_first.take() {
            self.run_inference_turn(
                TurnRequest::Watch {
                    turn_id,
                    waiting: Vec::new(),
                },
                cmd_tx,
                cmd_rx,
            )
            .await?;
            return Ok(true);
        }

        // ── The side conversation: back from it, or into it ──
        if std::mem::take(&mut self.leave_side_requested)
            && let Some((turn_id, waiting)) = self.leave_side().await
        {
            self.run_inference_turn(TurnRequest::Watch { turn_id, waiting }, cmd_tx, cmd_rx)
                .await?;
            return Ok(true);
        }
        // ── A sub-agent's thread, opened from the panel mid-turn ──
        if let Some((target, turn)) = self.agent_from_turn.take() {
            let request = match self.enter_agent(target, Some(turn.clone())).await {
                Some(running) => TurnRequest::Watch {
                    turn_id: running,
                    waiting: Vec::new(),
                },
                // Not opened: back to the turn it left.
                None if self.side.is_none() => TurnRequest::Watch {
                    turn_id: turn,
                    waiting: Vec::new(),
                },
                None => return Ok(true),
            };
            self.run_inference_turn(request, cmd_tx, cmd_rx).await?;
            return Ok(true);
        }
        if let Some((question, turn)) = self.side_from_turn.take() {
            if let CommandOutcome::StartInference(input) =
                self.enter_side(&question, Some(turn)).await
            {
                self.run_inference_turn(TurnRequest::Prompt(input), cmd_tx, cmd_rx)
                    .await?;
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// The next queued message or pending command, if the TUI is idle. True
    /// when something ran, so the loop starts over.
    async fn run_pending_command(
        &mut self,
        cmd_tx: &mpsc::Sender<crate::inference::TurnCommand>,
        cmd_rx: &mut mpsc::Receiver<crate::inference::TurnCommand>,
    ) -> Result<bool> {
        // ── A message queued during the last turn: the next prompt ──
        // One per turn, as Codex sends them. The input box keeps what
        // is being typed, with its pastes and images.
        let mut draft = None;
        let mut waited = false;
        if self.tui_state == TuiState::Idle
            && self.pending_command.is_none()
            && matches!(self.prompt_mode, PromptMode::Chat)
            && let Some(message) = self.queued.next()
        {
            waited = message.waited;
            if !waited {
                let icon = crate::mode::icon(self.mode);
                self.scroll_buffer
                    .push_lines(crate::tui_output::sent_prompt(icon, &message.text));
            }
            draft = Some((
                std::mem::replace(&mut self.pastes.list, message.pastes),
                std::mem::replace(&mut self.pasted_images, message.images),
            ));
            self.pending_command = Some(message.text);
        }

        // ── Dispatch pending commands ────────────────────
        if self.tui_state == TuiState::Idle
            && let Some(raw) = self.pending_command.take()
        {
            // Offline: a prompt reconnects first; a command such as
            // /quit needs no server. Still offline, the prompt goes
            // back to the input box.
            if self.offline && !raw.trim_start().starts_with('/') {
                let running = self.reconnect().await;
                // A mode dropped on reconnecting: the prompt goes back to the
                // input box at once, as Codex keeps it, before any turn the
                // server kept running is followed.
                let dropped = std::mem::take(&mut self.mode_dropped);
                let mut put_back = |ctx: &mut Self| {
                    ctx.textarea.set_text_clearing_elements(&raw);
                    if let Some((pastes, images)) = draft.take() {
                        ctx.pastes.list.extend(pastes);
                        ctx.pasted_images.extend(images);
                    }
                };
                if dropped {
                    put_back(self);
                }
                if let Some(turn_id) = running {
                    self.run_inference_turn(
                        TurnRequest::Watch {
                            turn_id,
                            waiting: Vec::new(),
                        },
                        cmd_tx,
                        cmd_rx,
                    )
                    .await?;
                }
                if self.offline || self.should_quit || dropped {
                    if !dropped {
                        put_back(self);
                    }
                    return Ok(true);
                }
            }
            let outcome = self.dispatch_command(&raw).await;
            // `/review` and `/compact` go back to the queue, with their
            // pastes, if a turn Koda started comes first.
            let typed = matches!(outcome, CommandOutcome::Review(_) | CommandOutcome::Compact)
                .then(|| crate::queued::QueuedMessage {
                    waited,
                    ..crate::queued::QueuedMessage::take(
                        raw.clone(),
                        &mut self.pastes.list,
                        &mut self.pasted_images,
                    )
                })
                .unwrap_or_default();
            if let Some((pastes, images)) = draft.take() {
                self.pastes.list.extend(pastes);
                self.pasted_images.extend(images);
            }
            match outcome {
                CommandOutcome::NoInput => {}
                CommandOutcome::Handled => return Ok(true),
                CommandOutcome::Quit => {
                    self.should_quit = true;
                    return Ok(true);
                }
                CommandOutcome::StartInference(input) => {
                    self.run_inference_turn(TurnRequest::Prompt(input), cmd_tx, cmd_rx)
                        .await?;
                    return Ok(true);
                }
                CommandOutcome::Review(target) => {
                    self.run_inference_turn(TurnRequest::Review(target, typed), cmd_tx, cmd_rx)
                        .await?;
                    return Ok(true);
                }
                CommandOutcome::Compact => {
                    self.run_inference_turn(TurnRequest::Compact(typed), cmd_tx, cmd_rx)
                        .await?;
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Redraw, then wait for keyboard input or the host's messages.
    async fn wait_idle(
        &mut self,
        cmd_tx: &mpsc::Sender<crate::inference::TurnCommand>,
        cmd_rx: &mut mpsc::Receiver<crate::inference::TurnCommand>,
    ) -> Result<()> {
        self.show_next_request();
        // The host answered an `@` search: the dropdown shows it.
        if self.file_search.take_fresh() {
            self.refresh_mention_menu();
        }
        // The host answered the `/resume` picker's search.
        if let Some((term, found)) = self.thread_search.take_fresh() {
            self.show_found_threads(&term, found);
        }
        // Redraw viewport (resize if textarea grew/shrank)
        self.draw()?;

        // ── Idle: wait for keyboard input or bg-agent activity ──
        //
        // The optional paste-burst flush arm (#1186) only races the
        // event branch when a non-bracketed paste is currently being
        // accumulated. The `if` guard makes the branch disabled when
        // there's no pending burst, so we don't churn timers in the
        // common case (idle waiting for the user). When a burst IS
        // active and the user stops typing, the timer fires and we
        // commit the buffered text into the textarea as one insert.
        tokio::select! {
            Some(Ok(ev)) = self.crossterm_events.next() => {
                self.handle_idle_event(ev).await?;
            }
            // The host's messages while idle, a set-aside one first.
            message = host_messages::next_host_event(&mut self.client, &mut self.held),
                if !self.offline =>
            {
                // The host is gone: the shared server stopped or the
                // connection broke. Reconnect, as Codex's TUI does, and
                // follow a turn the server kept running.
                let Some(message) = message else {
                    if let Some(turn_id) = self.reconnect().await {
                        self.run_inference_turn(
                            TurnRequest::Watch {
                                turn_id,
                                waiting: Vec::new(),
                            },
                            cmd_tx,
                            cmd_rx,
                        )
                        .await?;
                    }
                    return Ok(());
                };
                // A turn the host started by itself, on the thread's
                // goal: follow it as one of ours.
                if let Some(turn_id) = host_messages::turn_started(&message, &self.thread.id) {
                    let turn_id = turn_id.to_string();
                    self.run_inference_turn(
                        TurnRequest::Watch {
                            turn_id,
                            waiting: Vec::new(),
                        },
                        cmd_tx,
                        cmd_rx,
                    )
                    .await?;
                    return Ok(());
                }
                self.absorb_idle_message(message);
            }
            // #1354: bg-activity overlay self-perpetuating tick.
            // `TuiContext::draw()` calls `schedule_frame_in(1 s)`
            // whenever there's non-terminal bg work, so this arm
            // wakes the loop on each tick \u2014 the loop iterates,
            // calls `draw()` again at the top, and the cycle
            // continues until work drains. Without this arm the
            // notification would queue with no consumer and the
            // pill freezes between engine events / keystrokes.
            Some(()) = self.draw_rx.recv() => {
                // No body needed: redraw happens via `self.draw()?`
                // at the top of the next loop iteration.
            }
            _ = tokio::time::sleep(
                crate::composer::paste_burst::PasteBurst::recommended_flush_delay(),
            ), if self.paste_burst.is_active() => {
                self.flush_paste_burst_if_due();
            }
        }
        Ok(())
    }

    // ═══════════════════════════════════════════════════════════
    // Command dispatch (slash commands, dropdown openers, inference prep)
    // ═══════════════════════════════════════════════════════════

    /// Dispatch a raw input string.
    async fn dispatch_command(&mut self, raw: &str) -> CommandOutcome {
        let input = raw.trim().to_string();
        if input.is_empty() {
            return CommandOutcome::NoInput;
        }
        // In a sub-agent's thread no turn runs here now: nothing takes a
        // prompt, and commands wait for the return.
        if self.in_agent_view() {
            if input.starts_with('/') {
                crate::tui_output::warn_msg(
                    &mut self.scroll_buffer,
                    "Commands work in the main thread: Ctrl+C on an empty prompt returns."
                        .to_string(),
                );
                return CommandOutcome::Handled;
            }
            return self.agent_prompt();
        }
        if input.starts_with('/') {
            return self.dispatch_slash(&input).await;
        }
        self.prepare_inference_start(&input).await
    }

    async fn dispatch_slash(&mut self, input: &str) -> CommandOutcome {
        if self.refuse_in_side(input) {
            return CommandOutcome::Handled;
        }
        // The archived thread it is in, asked for by name: opened again.
        if let Some(id) = input.strip_prefix("/resume ")
            && self.host_thread.is_empty()
            && self.archived_in.starts_with(id.trim())
        {
            self.reopen_archived = true;
        }
        if let Some(outcome) = self.dispatch_thread_slash(input).await {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_settings_slash(input).await {
            return outcome;
        }

        let before = self.thread.id.clone();
        let action = tui_commands::handle_slash_command(
            &mut self.scroll_buffer,
            input,
            &mut self.thread,
            &mut self.renderer,
            &self.project_root,
            &mut self.pending_command,
            &mut self.menu,
            &mut self.child_activity,
            &self.client,
        )
        .await;
        // `/resume <id>` chose another thread: it opens in the launch
        // flags' mode, as one picked from the list does.
        if input.starts_with("/resume ") && self.thread.id != before {
            self.resume_in = self.resume_in.or(self.launch_mode);
        }

        self.finish_slash(action).await
    }

    /// The mode a pick that couldn't be opened asked for, kept for the next
    /// one. Not the launch flags' own: every resume applies that again, and
    /// kept, it would also win over a mode chosen while the TUI's own thread
    /// was archived, when that thread opens again.
    pub(crate) fn kept_for_next_pick(
        &self,
        mode: Option<koda_client::protocol::state::TrustMode>,
    ) -> Option<koda_client::protocol::state::TrustMode> {
        mode.filter(|mode| Some(*mode) != self.launch_mode)
    }

    /// The slash commands that edit the composer or work on the thread:
    /// `/vim` to `/status`. `Some` when one took the input.
    async fn dispatch_thread_slash(&mut self, input: &str) -> Option<CommandOutcome> {
        if input.trim() == "/vim" {
            // Toggle vim-mode editing on the textarea (PR 3 of #1178).
            // The textarea owns the mode flag; we just flip it and emit
            // a confirmation line so the user sees the change in scrollback.
            // The status-bar `VIM:NORMAL` / `VIM:INSERT` pill (rendered in
            // `tui_viewport::draw_viewport`) reflects the current mode on
            // the next frame.
            let now_on = !self.textarea.is_vim_enabled();
            self.textarea.set_vim_enabled(now_on);
            let msg = if now_on {
                "Vim mode: ON \u{2014} Esc \u{2192} NORMAL, i/a/o \u{2192} INSERT."
            } else {
                "Vim mode: OFF."
            };
            self.scroll_buffer.push(Line::from(Span::styled(
                msg,
                Style::default().fg(Color::Cyan),
            )));
            return Some(CommandOutcome::Handled);
        }
        if input.trim() == "/model" {
            self.open_model_picker().await;
            return Some(CommandOutcome::Handled);
        }
        if matches!(input.trim(), "/new" | "/clear") {
            self.start_new_thread().await;
            return Some(CommandOutcome::Handled);
        }
        if input.trim() == "/fork" {
            self.fork_thread().await;
            return Some(CommandOutcome::Handled);
        }
        if input.trim() == "/archive" {
            self.ask_archive();
            return Some(CommandOutcome::Handled);
        }
        if let Some(arg) = input
            .trim()
            .strip_prefix("/review")
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            let arg = input::expand_pastes(arg, &self.pastes.list);
            return Some(self.enter_review(&arg).await);
        }
        if let Some(question) = ["/side", "/btw"].iter().find_map(|command| {
            input
                .trim()
                .strip_prefix(command)
                .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        }) {
            return Some(self.enter_side(question, None).await);
        }
        if input.trim() == "/status" {
            self.show_status().await;
            return Some(CommandOutcome::Handled);
        }
        None
    }

    /// The slash commands on the goal, the project, the provider, MCP and the
    /// thread picker: `/goal` to `/resume`. `Some` when one took the input.
    async fn dispatch_settings_slash(&mut self, input: &str) -> Option<CommandOutcome> {
        if let Some(arg) = input
            .trim()
            .strip_prefix("/goal")
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            // What was pasted, not its marker, which names nothing to the model.
            let arg = input::expand_pastes(arg, &self.pastes.list);
            goal::command(
                &self.client.request_handle(),
                &self.thread.id,
                &arg,
                &mut self.scroll_buffer,
            )
            .await;
            return Some(CommandOutcome::Handled);
        }
        if let Some(name) = input
            .trim()
            .strip_prefix("/rename")
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            self.rename_thread(name).await;
            return Some(CommandOutcome::Handled);
        }
        if let Some(count) = input
            .trim()
            .strip_prefix("/rewind")
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            self.rewind_thread(count).await;
            return Some(CommandOutcome::Handled);
        }
        if input.trim() == "/init" {
            return Some(self.init_project());
        }
        if let Some(prompt) = input
            .trim()
            .strip_prefix("/plan")
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            return Some(self.enter_plan(prompt.trim()).await);
        }
        if input.trim() == "/provider" {
            self.open_provider_picker();
            return Some(CommandOutcome::Handled);
        }
        if let Some(arg) = input.trim().strip_prefix("/provider ") {
            let arg = arg.trim();
            if menus::is_provider_url(arg) {
                // A URL is the endpoint itself: the host tells the provider
                // from it, as `koda --base-url` does, and the choice is saved
                // like a name picked from the wizard.
                self.switch_provider(None, Some(arg.trim_end_matches('/').to_string()), None)
                    .await;
            } else {
                self.start_provider_wizard(arg).await;
            }
            return Some(CommandOutcome::Handled);
        }
        if let Some(arg) = input
            .trim()
            .strip_prefix("/mcp")
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            self.handle_mcp(arg.trim()).await;
            return Some(CommandOutcome::Handled);
        }
        if input.trim() == "/resume" {
            self.open_thread_picker().await;
            return Some(CommandOutcome::Handled);
        }
        None
    }

    /// What the TUI does for the action a slash command asked for.
    async fn finish_slash(&mut self, action: SlashAction) -> CommandOutcome {
        match action {
            SlashAction::Continue => {
                self.reinit_after_slash().await;
                CommandOutcome::Handled
            }
            SlashAction::OpenKeyMenu => {
                self.open_key_picker().await;
                CommandOutcome::Handled
            }
            SlashAction::OpenFeedback => {
                self.open_feedback_picker();
                CommandOutcome::Handled
            }
            SlashAction::ChangeModel(model) => {
                self.change_model(&model, settings::ModelScope::Default)
                    .await;
                CommandOutcome::Handled
            }
            SlashAction::Memory => {
                self.memory_command();
                CommandOutcome::Handled
            }
            SlashAction::Context(arg) => {
                self.context_command(arg.as_deref()).await;
                CommandOutcome::Handled
            }
            SlashAction::Compact => CommandOutcome::Compact,
            SlashAction::Prompt { typed, message } => CommandOutcome::StartInference(TurnInput {
                message,
                images: Vec::new(),
                mentions: Vec::new(),
                typed,
                pastes: Vec::new(),
                pasted_images: Vec::new(),
            }),
            SlashAction::Quit => {
                self.scroll_buffer
                    .push(Line::styled("Goodbye!", Style::default().fg(Color::Cyan)));
                CommandOutcome::Quit
            }
        }
    }

    async fn reinit_after_slash(&mut self) {
        // Fullscreen mode: no terminal reinit needed.
        // Just refresh completer state and model name.
        self.refresh_model_names().await;
        self.renderer.model = self.settings.model.clone();
    }

    async fn prepare_inference_start(&mut self, input: &str) -> CommandOutcome {
        let mut processed = input::process_input(input);
        let pastes = self.pastes.take();
        // Pasted images whose markers are still in the text, in their
        // order, then any image path typed in the text.
        let pasted_images = std::mem::take(&mut self.pasted_images);
        let mut images = input::images_by_marker(input, &pasted_images);
        images.append(&mut processed.images);
        processed.images = images;
        self.warn_of_missing_images(input, &pasted_images);

        for (i, _img) in processed.images.iter().enumerate() {
            self.scroll_buffer.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    format!("\u{1f5bc} Image {}", i + 1),
                    Style::default().fg(Color::Magenta),
                ),
            ]));
        }

        for path in &processed.mentions {
            self.scroll_buffer.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    format!("\u{1f4ce} {path}"),
                    Style::default().fg(Color::Cyan),
                ),
            ]));
        }
        let mut user_message = processed.prompt.clone();

        // Each paste goes where its marker is.
        user_message = input::expand_pastes(&user_message, &pastes);

        // The host saves the message and titles a new thread from it; a
        // message it couldn't save comes back to the input box
        // (`run_inference_turn`).
        CommandOutcome::StartInference(TurnInput {
            message: user_message,
            images: processed.images,
            mentions: processed.mentions,
            typed: input.to_string(),
            pastes,
            pasted_images,
        })
    }

    // ═══════════════════════════════════════════════════════════
    // Idle-mode event handling (keyboard, paste, menu, wizard, history)
    // ═══════════════════════════════════════════════════════════
}

#[cfg(test)]
mod opening_tests {
    use super::opening_refused;
    use koda_client::RequestError;
    use koda_client::protocol::rpc::{ErrorObject, codes};

    fn refused(message: &str) -> RequestError {
        RequestError::Server {
            method: "thread/start",
            error: ErrorObject::new(codes::INVALID_REQUEST, message),
        }
    }

    #[test]
    fn a_thread_written_elsewhere_says_where_and_what_to_do() {
        let said = opening_refused(refused("thread abc already has an active writer"));
        assert!(
            said.starts_with("This thread is open in another Koda process"),
            "{said}"
        );
        assert!(said.contains("the background server"), "{said}");
        assert!(said.contains("close it there"), "{said}");
    }

    #[test]
    fn other_refusals_read_as_before() {
        let said = opening_refused(refused("no thread 'abc'"));
        assert_eq!(said, "thread/start failed: no thread 'abc' (code -32600)");
    }
}
