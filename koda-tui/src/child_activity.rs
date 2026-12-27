//! What the activity overlay shows: the turn's sub-agents and the
//! thread's background processes (#1210).
//!
//! Stateful counterpart to the pure-render
//! [`crate::widgets::child_activity_overlay`] widget. Both kinds of row
//! come from what the host sends, not from the engine's registries:
//!
//! - **Sub-agents** from the turn's items: an `InvokeAgent` call starting
//!   adds a row, the calls and notices under it say what it does now, and
//!   its completion removes the row. Sub-agents run inside the turn, so the
//!   turn's end clears any left. Claude Code's panel below the prompt
//!   works the same way.
//! - **Background processes and agents** from what the host says of them:
//!   `thread/backgroundTerminals/changed`, the whole list each time it
//!   changes, as Claude Code's `background_tasks_changed` carries its live
//!   set, after one `thread/backgroundTerminals/list` when the TUI comes
//!   to a thread (opening it, switching, reconnecting). Nothing is asked
//!   again on a timer. They outlive the turn; `/stop` stops them.
//!
//! The hint row says what stops what: Esc interrupts the turn and its
//! sub-agents, `/stop` the background processes. Codex's TUI draws the
//! same split.
//!
//! It is also a panel, as Claude Code's subagent panel below the prompt:
//! `↓` on an empty prompt focuses its first row, `↑`/`↓` move, Enter opens
//! a sub-agent's thread ([`crate::tui_context::agent_view`]), `x` stops
//! the row's agent or process, and Esc gives the prompt its keys back.

use crate::widgets::child_activity_overlay::{ActivityRow, ActivityStatus, MAX_VISIBLE};
use koda_client::protocol::background::{BackgroundAgent, BackgroundTerminal};
use std::time::{Duration, Instant};

/// A sub-agent of the running turn: its `InvokeAgent` call.
#[derive(Debug, Clone)]
struct AgentRow {
    /// The call's item id.
    call: String,
    name: String,
    /// When its call started.
    started: Instant,
    /// Its latest tool call or notice, if any yet.
    activity: Option<String>,
    /// Esc asked the turn to stop; the row goes red until its call ends.
    cancelling: bool,
    /// Its own thread, once its turn there has started.
    thread: Option<String>,
}

/// What a panel row is: what Enter opens and `x` stops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelTarget {
    /// A sub-agent: its name, its thread once it has one, and a
    /// background one's id.
    Agent {
        name: String,
        thread: Option<String>,
        id: Option<String>,
    },
    /// A background process.
    Process { id: String },
}

/// What a key did in the focused panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelKey {
    /// The panel isn't focused, or the key gives the prompt its keys back
    /// and is the prompt's.
    NotMine,
    /// It moved the focus, or gave the prompt its keys back.
    Handled,
    /// Enter on a sub-agent with a thread: open it.
    Open(PanelTarget),
    /// `x`: stop the row's agent or process.
    Stop(PanelTarget),
}

/// The overlay's state. Carry one on `TuiContext`.
#[derive(Debug, Clone, Default)]
pub struct ChildActivityTracker {
    /// The turn's sub-agents, in the order they started.
    agents: Vec<AgentRow>,
    /// The background processes, as the host last listed them, oldest
    /// first.
    processes: Vec<BackgroundTerminal>,
    /// The model's background agents, as the host last listed them, oldest
    /// first.
    background_agents: Vec<BackgroundAgent>,
    /// The thread they are listed for: another needs one list, then its
    /// `changed` notifications keep it current.
    listed_for: Option<String>,
    /// The row the panel's focus is on, in [`Self::targets`]' order.
    focus: Option<usize>,
}

/// A mode as the panel names it.
fn mode_name(mode: koda_client::protocol::state::TrustMode) -> &'static str {
    use koda_client::protocol::state::TrustMode;
    match mode {
        TrustMode::Plan => "Plan",
        TrustMode::Auto => "Auto",
    }
}

impl ChildActivityTracker {
    /// An `InvokeAgent` call started: its sub-agent gets a row.
    pub fn agent_started(&mut self, call: &str, name: &str) {
        if self.agents.iter().any(|a| a.call == call) {
            return;
        }
        self.agents.push(AgentRow {
            call: call.to_string(),
            name: name.to_string(),
            started: Instant::now(),
            activity: None,
            cancelling: false,
            thread: None,
        });
    }

    /// A sub-agent found running when the TUI follows a turn it didn't
    /// see start ([`crate::tui_context::TuiContext::backfill_agents`]): its
    /// row, with the thread it runs in and how long it has run. A row it
    /// already has keeps its own start.
    pub fn agent_running(&mut self, call: &str, name: &str, thread: &str, ran: Duration) {
        if !self.agents.iter().any(|a| a.call == call) {
            let now = Instant::now();
            self.agents.push(AgentRow {
                call: call.to_string(),
                name: name.to_string(),
                started: now.checked_sub(ran).unwrap_or(now),
                activity: None,
                cancelling: false,
                thread: None,
            });
        }
        self.agent_thread(call, thread);
    }

    /// The threads of the background agents the host last listed.
    pub fn background_threads(&self) -> impl Iterator<Item = &str> {
        self.background_agents
            .iter()
            .filter_map(|a| a.thread_id.as_deref())
    }

    /// The sub-agent of `call` runs in `thread`: its turn there has
    /// started.
    pub fn agent_thread(&mut self, call: &str, thread: &str) {
        if let Some(row) = self.agents.iter_mut().find(|a| a.call == call) {
            row.thread = Some(thread.to_string());
        }
    }

    /// What each row is, in the order [`Self::build_rows`] draws them.
    pub fn targets(&self) -> Vec<PanelTarget> {
        let agents = self.agents.iter().map(|a| PanelTarget::Agent {
            name: a.name.clone(),
            thread: a.thread.clone(),
            id: None,
        });
        let background = self.background_agents.iter().map(|a| PanelTarget::Agent {
            name: a.agent_name.clone(),
            thread: a.thread_id.clone(),
            id: Some(a.agent_id.clone()),
        });
        let processes = self.processes.iter().map(|p| PanelTarget::Process {
            id: p.process_id.clone(),
        });
        agents.chain(background).chain(processes).collect()
    }

    /// Focus the panel's first row, as `↓` on an empty prompt does;
    /// whether there was one.
    pub fn focus_panel(&mut self) -> bool {
        if self.targets().is_empty() {
            return false;
        }
        self.focus = Some(0);
        true
    }

    /// Take the keys back from the panel, for a question that wants them.
    pub fn leave_panel(&mut self) {
        self.focus = None;
    }

    /// Whether the panel has the keys.
    pub fn panel_focused(&self) -> bool {
        self.focus.is_some()
    }

    /// A key while the panel may have the focus, as Claude Code's subagent
    /// panel takes them: `↑`/`↓` move, Enter opens a sub-agent, `x` stops
    /// the row's work, Esc gives the prompt its keys back. `↑` on the first
    /// row does too; any other key goes to the prompt.
    pub fn panel_key(&mut self, key: crossterm::event::KeyEvent) -> PanelKey {
        use crossterm::event::{KeyCode, KeyModifiers};
        let Some(at) = self.focus else {
            return PanelKey::NotMine;
        };
        let targets = self.targets();
        if targets.is_empty() {
            self.focus = None;
            return PanelKey::NotMine;
        }
        let at = at.min(targets.len() - 1);
        self.focus = Some(at);
        if !key.modifiers.difference(KeyModifiers::SHIFT).is_empty() {
            self.focus = None;
            return PanelKey::NotMine;
        }
        match key.code {
            KeyCode::Down => {
                self.focus = Some((at + 1).min(targets.len() - 1));
                PanelKey::Handled
            }
            KeyCode::Up if at > 0 => {
                self.focus = Some(at - 1);
                PanelKey::Handled
            }
            KeyCode::Up | KeyCode::Esc => {
                self.focus = None;
                PanelKey::Handled
            }
            KeyCode::Enter => match &targets[at] {
                target @ PanelTarget::Agent {
                    thread: Some(_), ..
                } => {
                    self.focus = None;
                    PanelKey::Open(target.clone())
                }
                // Not started yet, or a process: nothing to open.
                _ => PanelKey::Handled,
            },
            KeyCode::Char('x') => PanelKey::Stop(targets[at].clone()),
            _ => {
                self.focus = None;
                PanelKey::NotMine
            }
        }
    }

    /// What the sub-agent of `call` does now: a tool call it started, a
    /// notice, or a call of its that failed.
    pub fn agent_activity(&mut self, call: &str, activity: String) {
        if let Some(row) = self.agents.iter_mut().find(|a| a.call == call) {
            row.activity = Some(activity);
        }
    }

    /// The `InvokeAgent` call ended: its row goes.
    pub fn agent_ended(&mut self, call: &str) {
        self.agents.retain(|a| a.call != call);
    }

    /// Esc or Ctrl+C stopped the turn: its sub-agents' rows go red until
    /// their last statuses arrive.
    pub fn mark_agents_cancelling(&mut self) {
        for row in self.agents.iter_mut() {
            row.cancelling = true;
        }
    }

    /// The turn ended, and its sub-agents with it.
    pub fn clear_agents(&mut self) {
        self.agents.clear();
    }

    /// The background processes the host now lists.
    pub fn set_processes(&mut self, processes: Vec<BackgroundTerminal>) {
        self.processes = processes;
    }

    /// The background processes and background agents the host now lists
    /// for `thread`, answering `list` or in a `changed` notification.
    pub fn set_background(
        &mut self,
        thread: &str,
        processes: Vec<BackgroundTerminal>,
        agents: Vec<BackgroundAgent>,
    ) {
        self.background_agents = agents;
        self.set_processes(processes);
        self.listed_for = Some(thread.to_string());
    }

    /// Whether to ask the host for `thread`'s background work: once, when
    /// the TUI comes to it. From then on the host says when it changes.
    pub fn list_due(&self, thread: &str) -> bool {
        self.listed_for.as_deref() != Some(thread)
    }

    /// Asked for `thread`'s list, whatever the answer: a thread the host
    /// can't list (a sub-agent's, viewed) isn't asked again and again.
    pub fn listed(&mut self, thread: &str) {
        self.listed_for = Some(thread.to_string());
    }

    /// The connection to the host went: what it said before may be stale,
    /// so the next thread the TUI shows is listed again.
    pub fn forget_listing(&mut self) {
        self.listed_for = None;
    }

    /// Whether any background process is listed.
    pub fn has_processes(&self) -> bool {
        !self.processes.is_empty() || !self.background_agents.is_empty()
    }

    /// The rows to draw, at most [`MAX_VISIBLE`], and how many there are
    /// in all: sub-agents in spawn order, then processes, oldest first.
    pub fn build_rows(&self) -> (Vec<ActivityRow>, usize) {
        // `startedAt` is in Unix milliseconds.
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        let agents = self.agents.iter().map(|a| ActivityRow {
            icon: "\u{1f916}", // 🤖
            label: a.name.clone(),
            age: format_age(a.started.elapsed()),
            activity: a.activity.clone(),
            status: if a.cancelling {
                ActivityStatus::Cancelling
            } else {
                ActivityStatus::Running
            },
            selected: false,
        });
        let processes = self.processes.iter().map(|p| ActivityRow {
            icon: "\u{1f41a}", // 🐚
            label: format!("process:{}", p.process_id),
            age: format_age(Duration::from_millis(
                now_ms.saturating_sub(p.started_at).max(0) as u64,
            )),
            // Processes have no activity stream; the command tells two
            // `cargo build`s apart.
            activity: Some(p.command.clone()),
            status: ActivityStatus::Running,
            selected: false,
        });
        let background_agents = self.background_agents.iter().map(|a| ActivityRow {
            icon: "\u{1f916}", // 🤖
            // The mode its next call runs in: a thread switched to Plan
            // shows its background agents in Plan too.
            label: format!(
                "{} {} \u{b7} {}",
                a.agent_name,
                a.agent_id,
                mode_name(a.mode)
            ),
            age: format_age(Duration::from_millis(
                now_ms.saturating_sub(a.started_at).max(0) as u64,
            )),
            // Its task tells two `explore`s apart, unless it waits for you.
            activity: Some(if a.waiting_for_approval {
                "\u{23f8} waiting for your approval".to_string()
            } else {
                a.prompt.lines().next().unwrap_or_default().to_string()
            }),
            status: ActivityStatus::Running,
            selected: false,
        });
        let mut all: Vec<ActivityRow> = agents.chain(background_agents).chain(processes).collect();
        let total = all.len();
        if let Some(at) = self.focus.filter(|_| total > 0) {
            let at = at.min(total - 1);
            all[at].selected = true;
            // The rows up to it, so that what Enter and `x` act on shows.
            all.drain(..(at + 1).saturating_sub(MAX_VISIBLE));
        }
        all.truncate(MAX_VISIBLE);
        (all, total)
    }

    /// What the hint row says stops the rows shown, or, with the panel
    /// focused, what its keys do.
    pub fn hint(&self) -> &'static str {
        if self.focus.is_some() {
            return "\u{2191}\u{2193} to select \u{b7} Enter to open \u{b7} x to stop \u{b7} Esc to go back";
        }
        match (!self.agents.is_empty(), self.has_processes()) {
            (true, true) => "Esc to interrupt \u{b7} /stop to stop background work",
            (true, false) => "Esc to interrupt",
            _ => "/stop to stop",
        }
    }
}

/// Format an age into a compact string suitable for the overlay's
/// age column. Always includes sub-unit precision so the value
/// changes at least once per second while the sub-agent is alive
/// (#1360 \u2014 was `"1m"` for a full 60s interval, leaving the user
/// unable to tell if the pill was frozen).
///
/// | Duration       | Format    | Example   |
/// |----------------|-----------|-----------|
/// | `< 1s`         | `<1s`     | `<1s`     |
/// | `< 60s`        | `XXs`     | `42s`     |
/// | `< 10m`        | `XmXXs`   | `1m43s`   |
/// | `< 60m`        | `XXmXXs`  | `15m23s`  |
/// | `< 10h`        | `XhXXm`   | `1h23m`   |
/// | `\u{2265} 10h`        | `XXhXXm`  | `25h59m`  |
///
/// Width varies from 3 to 6 graphemes; the overlay's column is
/// padded to 6 cells so the `(AGE)` parens align across rows.
fn format_age(d: Duration) -> String {
    let secs = d.as_secs();
    if secs == 0 {
        "<1s".to_string()
    } else if secs < 60 {
        // Right-pad to 2 digits so single-digit seconds align with
        // double-digit ones (`\" 4s\"` vs `\"42s\"`).
        format!("{secs:>2}s")
    } else if secs < 3600 {
        // Always include the seconds component so the value ticks
        // every second (the whole point of #1360). Width is 5 chars
        // for single-digit minutes (`1m43s`), 6 for double-digit
        // (`15m23s`).
        let m = secs / 60;
        let s = secs % 60;
        format!("{m}m{s:02}s")
    } else {
        // At hour scale, second precision is irrelevant for the
        // "is it alive?" feedback loop \u2014 minutes still tick visibly
        // every 60s, and longer-running agents are usually waiting
        // on a slow tool (e.g. cargo build) where the user already
        // knows the situation. Drop seconds; keep minutes.
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        format!("{h}h{m:02}m")
    }
}

// ── Tests ────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// A process started `age_secs` ago, with `startedAt` in Unix
    /// milliseconds, as the host sends it.
    fn process(pid: u32, command: &str, age_secs: i64) -> BackgroundTerminal {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        BackgroundTerminal {
            process_id: pid.to_string(),
            command: command.to_string(),
            description: None,
            cwd: "/tmp".into(),
            os_pid: pid,
            started_at: now_ms - age_secs * 1000,
        }
    }

    #[test]
    fn nothing_running_draws_nothing() {
        let (rows, total) = ChildActivityTracker::default().build_rows();
        assert!(rows.is_empty());
        assert_eq!(total, 0);
    }

    #[test]
    fn a_sub_agent_row_comes_with_its_call_and_goes_with_it() {
        let mut t = ChildActivityTracker::default();
        t.agent_started("call_1", "explore");
        let (rows, _) = t.build_rows();
        assert_eq!(rows[0].label, "explore");
        assert_eq!(rows[0].status, ActivityStatus::Running);
        assert_eq!(rows[0].activity, None);
        t.agent_ended("call_1");
        assert_eq!(t.build_rows().1, 0);
    }

    #[test]
    fn activity_shows_the_latest_call_or_notice() {
        let mut t = ChildActivityTracker::default();
        t.agent_started("call_1", "explore");
        t.agent_activity("call_1", "Read src/auth.rs".into());
        assert_eq!(
            t.build_rows().0[0].activity.as_deref(),
            Some("Read src/auth.rs")
        );
        t.agent_activity("call_1", "Bash \u{2717}".into());
        assert_eq!(
            t.build_rows().0[0].activity.as_deref(),
            Some("Bash \u{2717}")
        );
    }

    #[test]
    fn activity_for_an_unknown_call_adds_no_row() {
        let mut t = ChildActivityTracker::default();
        t.agent_activity("call_9", "Read x".into());
        assert_eq!(t.build_rows().1, 0);
    }

    #[test]
    fn interrupting_turns_the_sub_agents_red_and_the_turns_end_clears_them() {
        let mut t = ChildActivityTracker::default();
        t.agent_started("call_1", "a");
        t.mark_agents_cancelling();
        assert_eq!(t.build_rows().0[0].status, ActivityStatus::Cancelling);
        t.clear_agents();
        assert_eq!(t.build_rows().1, 0);
    }

    #[test]
    fn background_agents_are_listed_after_the_turns_sub_agents() {
        let mut t = ChildActivityTracker::default();
        t.agent_started("call-1", "explore");
        t.set_background(
            "s",
            vec![process(42, "cargo build", 8)],
            vec![BackgroundAgent {
                agent_id: "a1b2".into(),
                agent_name: "task".into(),
                prompt: "write the tests\nand run them".into(),
                started_at: 0,
                waiting_for_approval: false,
                thread_id: None,
                mode: koda_client::protocol::state::TrustMode::Auto,
            }],
        );
        let (rows, total) = t.build_rows();
        assert_eq!(total, 3);
        assert_eq!(rows[1].label, "task a1b2 \u{b7} Auto");
        assert_eq!(rows[1].activity.as_deref(), Some("write the tests"));
        assert!(rows[2].label.starts_with("process:"));
        t.set_background(
            "s",
            Vec::new(),
            vec![BackgroundAgent {
                agent_id: "a1b2".into(),
                agent_name: "task".into(),
                prompt: "write the tests".into(),
                started_at: 0,
                waiting_for_approval: true,
                thread_id: None,
                mode: koda_client::protocol::state::TrustMode::Plan,
            }],
        );
        let (rows, _) = t.build_rows();
        assert_eq!(
            rows[1].activity.as_deref(),
            Some("\u{23f8} waiting for your approval")
        );
        assert_eq!(
            rows[1].label, "task a1b2 \u{b7} Plan",
            "the mode its next call runs in, as the host lists it"
        );
        t.clear_agents();
        assert!(
            t.has_processes(),
            "a background agent keeps the list polling"
        );
        t.set_background("s", Vec::new(), Vec::new());
        assert!(!t.has_processes());
    }

    #[test]
    fn sub_agents_come_in_spawn_order_before_processes() {
        let mut t = ChildActivityTracker::default();
        t.set_processes(vec![process(42, "cargo build", 8)]);
        t.agent_started("call_1", "explore");
        t.agent_started("call_2", "verify");
        let labels: Vec<String> = t.build_rows().0.into_iter().map(|r| r.label).collect();
        assert_eq!(labels, ["explore", "verify", "process:42"]);
    }

    #[test]
    fn a_process_row_shows_its_command_and_age() {
        let mut t = ChildActivityTracker::default();
        t.set_processes(vec![process(42, "npm run dev", 12)]);
        let (rows, _) = t.build_rows();
        assert_eq!(rows[0].activity.as_deref(), Some("npm run dev"));
        assert!(
            rows[0].age == "12s" || rows[0].age == "13s",
            "{}",
            rows[0].age
        );
    }

    #[test]
    fn rows_past_the_cap_count_toward_the_total() {
        let mut t = ChildActivityTracker::default();
        t.set_processes((1..=7).map(|pid| process(pid, "sleep 30", 1)).collect());
        let (rows, total) = t.build_rows();
        assert_eq!(rows.len(), MAX_VISIBLE);
        assert_eq!(total, 7);
    }

    /// The row the panel's focus is on is among those that show: Enter and `x`
    /// act on it.
    #[test]
    fn the_focused_row_shows_past_the_cap() {
        use crossterm::event::KeyCode;
        let mut t = ChildActivityTracker::default();
        t.set_processes((1..=7).map(|pid| process(pid, "sleep 30", 1)).collect());
        t.focus_panel();
        for pressed in 1..=8 {
            t.panel_key(key(KeyCode::Down));
            let at = (pressed + 1).min(7);
            let (rows, total) = t.build_rows();
            let selected: Vec<&str> = rows
                .iter()
                .filter(|row| row.selected)
                .map(|row| row.label.as_str())
                .collect();
            assert_eq!(selected, [format!("process:{at}")]);
            assert_eq!((rows.len(), total), (MAX_VISIBLE, 7));
        }
    }

    /// A thread is listed once, when the TUI comes to it; its `changed`
    /// notifications keep it current from then on, however long a process
    /// runs. Another thread, or a reconnect, is listed again.
    #[test]
    fn a_thread_is_listed_once_and_then_kept_by_its_notifications() {
        let mut t = ChildActivityTracker::default();
        assert!(t.list_due("s1"));
        t.set_background("s1", vec![process(42, "sleep 30", 1)], Vec::new());
        assert!(!t.list_due("s1"), "listed again while a process runs");
        t.set_background("s1", Vec::new(), Vec::new());
        assert!(!t.list_due("s1"));
        assert!(t.list_due("s2"), "another thread needs its own list");
        t.listed("s2");
        assert!(!t.list_due("s2"));
        t.forget_listing();
        assert!(t.list_due("s2"), "a reconnect lists again");
    }

    #[test]
    fn the_hint_names_what_stops_the_rows_shown() {
        let mut t = ChildActivityTracker::default();
        t.set_processes(vec![process(42, "sleep 30", 1)]);
        assert_eq!(t.hint(), "/stop to stop");
        t.agent_started("call_1", "a");
        assert!(t.hint().starts_with("Esc to interrupt \u{b7} /stop"));
        t.set_processes(Vec::new());
        assert_eq!(t.hint(), "Esc to interrupt");
    }

    #[test]
    fn format_age_under_one_second() {
        assert_eq!(format_age(Duration::from_millis(500)), "<1s");
    }

    #[test]
    fn format_age_seconds_padded_to_two_digits() {
        assert_eq!(format_age(Duration::from_secs(4)), " 4s");
        assert_eq!(format_age(Duration::from_secs(42)), "42s");
    }

    /// #1360 regression: minute-scale ages MUST include the seconds
    /// component so the value ticks every second. Pre-fix, this
    /// returned `" 1m"` and `"15m"` \u2014 frozen for a full 60s interval
    /// while the user wondered if the sub-agent was alive.
    #[test]
    fn format_age_minutes_include_seconds() {
        assert_eq!(format_age(Duration::from_secs(60)), "1m00s");
        assert_eq!(format_age(Duration::from_secs(60 + 43)), "1m43s");
        assert_eq!(format_age(Duration::from_secs(9 * 60 + 59)), "9m59s");
        assert_eq!(format_age(Duration::from_secs(15 * 60 + 23)), "15m23s");
        assert_eq!(format_age(Duration::from_secs(59 * 60 + 59)), "59m59s");
    }

    /// #1360: at hour scale we drop seconds (irrelevant to the
    /// "is it alive?" feedback loop) but keep minutes so the value
    /// still ticks visibly every 60 seconds.
    #[test]
    fn format_age_hours_include_minutes_drop_seconds() {
        assert_eq!(format_age(Duration::from_secs(3600)), "1h00m");
        assert_eq!(format_age(Duration::from_secs(3600 + 23 * 60)), "1h23m");
        assert_eq!(format_age(Duration::from_secs(9 * 3600 + 59 * 60)), "9h59m");
        assert_eq!(
            format_age(Duration::from_secs(25 * 3600 + 59 * 60)),
            "25h59m"
        );
    }

    /// #1360: width contract the overlay column relies on. Widest
    /// possible output must fit the 6-cell padding in
    /// `child_activity_overlay`'s `format!(\" ({:>6}) \", row.age)`.
    #[test]
    fn format_age_width_never_exceeds_six_chars() {
        // Sample boundary values across all branches.
        for d in [
            Duration::from_millis(500),
            Duration::from_secs(1),
            Duration::from_secs(59),
            Duration::from_secs(60),
            Duration::from_secs(9 * 60 + 59),
            Duration::from_secs(59 * 60 + 59),
            Duration::from_secs(3600),
            Duration::from_secs(99 * 3600 + 59 * 60),
        ] {
            let s = format_age(d);
            assert!(
                s.chars().count() <= 6,
                "format_age({d:?}) = {s:?} exceeds 6-cell column width"
            );
        }
    }

    fn key(code: crossterm::event::KeyCode) -> crossterm::event::KeyEvent {
        crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE)
    }

    /// The panel takes keys as Claude Code's subagent panel does: focused,
    /// `↑`/`↓` move, Enter opens a sub-agent with a thread, `x` stops the
    /// row's work, and Esc, `↑` on the first row or any other key gives
    /// the prompt its keys back.
    #[test]
    fn the_panel_moves_opens_and_stops_its_rows() {
        use crossterm::event::KeyCode;
        let mut t = ChildActivityTracker::default();
        assert_eq!(t.panel_key(key(KeyCode::Down)), PanelKey::NotMine);
        assert!(!t.focus_panel(), "nothing to focus");
        t.agent_started("call-1", "explore");
        t.set_background(
            "s",
            vec![process(42, "cargo build", 8)],
            vec![BackgroundAgent {
                agent_id: "a1b2".into(),
                agent_name: "task".into(),
                prompt: "write the tests".into(),
                started_at: 0,
                waiting_for_approval: false,
                thread_id: Some("bg-thread".into()),
                mode: koda_client::protocol::state::TrustMode::Auto,
            }],
        );
        assert!(t.focus_panel());
        assert!(t.build_rows().0[0].selected);
        assert!(t.hint().contains("Enter to open"));
        // Its thread not known yet: nothing to open.
        assert_eq!(t.panel_key(key(KeyCode::Enter)), PanelKey::Handled);
        t.agent_thread("call-1", "child");
        let explore = PanelTarget::Agent {
            name: "explore".into(),
            thread: Some("child".into()),
            id: None,
        };
        assert_eq!(
            t.panel_key(key(KeyCode::Char('x'))),
            PanelKey::Stop(explore.clone())
        );
        assert_eq!(t.panel_key(key(KeyCode::Down)), PanelKey::Handled);
        assert_eq!(t.panel_key(key(KeyCode::Down)), PanelKey::Handled);
        assert_eq!(
            t.panel_key(key(KeyCode::Down)),
            PanelKey::Handled,
            "stays on the last"
        );
        assert!(t.build_rows().0[2].selected);
        assert_eq!(
            t.panel_key(key(KeyCode::Char('x'))),
            PanelKey::Stop(PanelTarget::Process { id: "42".into() })
        );
        assert_eq!(t.panel_key(key(KeyCode::Up)), PanelKey::Handled);
        assert_eq!(
            t.panel_key(key(KeyCode::Enter)),
            PanelKey::Open(PanelTarget::Agent {
                name: "task".into(),
                thread: Some("bg-thread".into()),
                id: Some("a1b2".into()),
            })
        );
        assert!(!t.panel_focused(), "opening gives the keys back");
        // Esc, `↑` on the first row, or typing give the prompt its keys back.
        assert!(t.focus_panel());
        assert_eq!(t.panel_key(key(KeyCode::Esc)), PanelKey::Handled);
        assert!(!t.panel_focused());
        assert!(t.focus_panel());
        assert_eq!(t.panel_key(key(KeyCode::Up)), PanelKey::Handled);
        assert!(!t.panel_focused());
        assert!(t.focus_panel());
        assert_eq!(t.panel_key(key(KeyCode::Char('h'))), PanelKey::NotMine);
        assert!(!t.panel_focused());
        assert!(!t.hint().contains("Enter to open"));
        // A focused row that ended: the focus moves to what is left.
        assert!(t.focus_panel());
        t.agent_ended("call-1");
        assert_eq!(
            t.panel_key(key(KeyCode::Char('x'))),
            PanelKey::Stop(PanelTarget::Agent {
                name: "task".into(),
                thread: Some("bg-thread".into()),
                id: Some("a1b2".into()),
            })
        );
    }
}
