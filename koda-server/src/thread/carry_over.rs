//! Background work that outlives the process running it. When the process
//! stops (`koda serve` making way for an update, or stopped), a thread's
//! background agents and commands still running are recorded in the store;
//! the thread's next process takes the record up as the thread opens, as
//! Codex's daemon snapshots the turns its shutdown interrupts and the next
//! daemon continues them, and as Claude Code carries a thread's background
//! agents and commands over to its next process.
//!
//! - **An agent goes on** in a new run on its own thread, under its old id,
//!   told Codex's words for a turn the restart cut off ([`CONTINUATION`]),
//!   in the mode its calls ran in, never wider, following the thread's mode
//!   to a stricter one from then on as any background agent does. Its finish
//!   reaches the model as any background agent's does.
//! - **Not in another mode.** One whose calls would now run in another mode
//!   than they did (the thread's mode is now stricter than the agent's)
//!   isn't continued, as Codex's recovery won't run an interrupted turn
//!   under a changed permission profile ("Recovery must not override a
//!   stricter saved or newly configured policy"). Unlike Codex, which says
//!   nothing, the model is told, and `SendMessage` continues it.
//! - **Commands can't move** between processes: they were stopped, and the
//!   model is told so at its next step.

use super::*;
use koda_state::thread_store::INTERRUPTED_BACKGROUND_KEY;
use serde::{Deserialize, Serialize};

/// What an agent cut off by a restart is told, Codex's words for a turn
/// its daemon's restart interrupted
/// (`app-server/src/request_processors/daemon_continuation.rs`).
pub(crate) const CONTINUATION: &str = "The server restarted and interrupted the previous turn. \
     Continue the unfinished work from the saved conversation. Check the current state before \
     repeating actions that may already have completed.";

/// A thread's background work as its process stopped.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Interrupted {
    #[serde(default)]
    agents: Vec<InterruptedAgent>,
    #[serde(default)]
    commands: Vec<InterruptedCommand>,
}

/// A background agent that was running.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InterruptedAgent {
    id: String,
    agent_name: String,
    /// The task it was last given.
    prompt: String,
    /// Its own thread; `None` if it was stopped before it had one.
    /// The alias is what a Koda before 0.10.0 left behind when it was updated.
    #[serde(alias = "sessionId")]
    thread_id: Option<String>,
    /// The mode its calls ran in: its own trust, or the thread's mode when
    /// that was stricter ([`koda_core::trust::FollowedMode`]).
    mode: koda_core::trust::TrustMode,
}

/// A background command that was running.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InterruptedCommand {
    pid: u32,
    command: String,
}

impl Interrupted {
    /// Whether it has background agents to take up, which a server
    /// reopens the thread for at once ([`crate::host`]): a command alone
    /// waits for the thread's next turn.
    pub(crate) fn has_agents(&self) -> bool {
        !self.agents.is_empty()
    }
}

/// The record stored for thread `id`, if any, left in place.
pub(crate) async fn peek(db: &koda_state::db::Database, id: &str) -> Option<Interrupted> {
    use koda_state::thread_store::ThreadStore;
    let text = db
        .get_metadata(id, INTERRUPTED_BACKGROUND_KEY)
        .await
        .ok()
        .flatten()?;
    serde_json::from_str(&text).ok()
}

/// What the model is told of `commands`, stopped with the process that
/// ran them.
fn commands_notice(commands: &[InterruptedCommand]) -> String {
    let mut text = String::from(
        "Koda's server restarted, which stopped these background commands you started. They \
         aren't running now; start again any that are still needed.\n",
    );
    for command in commands {
        text.push_str(&format!(
            "\n<background_command_stopped pid=\"{}\">\nCommand: {}\n</background_command_stopped>\n",
            command.pid, command.command
        ));
    }
    text
}

impl ThreadTask {
    /// Record the background agents and commands still running in the
    /// store, for the thread's next process, which takes them up
    /// ([`Self::take_up_interrupted_background`]). Called as the process
    /// stops, before they are stopped with the thread.
    pub(super) async fn record_interrupted_background(&self) {
        use koda_core::tools::bg_agents::AgentState;
        use koda_core::tools::bg_process::BgProcessStatus;
        use koda_state::thread_store::ThreadStore;
        let background = &self.thread.agent.tools.bg_registry;
        let agents: Vec<InterruptedAgent> = background
            .agents()
            .snapshot()
            .into_iter()
            .filter(|agent| agent.state == AgentState::Running)
            .map(|agent| InterruptedAgent {
                id: agent.id,
                agent_name: agent.agent_name,
                prompt: agent.prompt,
                thread_id: agent.thread_id,
                mode: agent.mode,
            })
            .collect();
        // The model's own commands: a sub-agent's go with its run, which
        // starts them again if it needs them.
        let commands: Vec<InterruptedCommand> = background
            .snapshot()
            .into_iter()
            .filter(|process| {
                process.status == BgProcessStatus::Running && process.spawner.is_none()
            })
            .map(|process| InterruptedCommand {
                pid: process.pid,
                command: process.command,
            })
            .collect();
        if agents.is_empty() && commands.is_empty() {
            return;
        }
        let record = Interrupted { agents, commands };
        let Ok(text) = serde_json::to_string(&record) else {
            return;
        };
        match self
            .thread
            .db
            .set_metadata(&self.thread.id, INTERRUPTED_BACKGROUND_KEY, &text)
            .await
        {
            Ok(()) => tracing::info!(
                "recorded {} background agent(s) and {} command(s) for the next process",
                record.agents.len(),
                record.commands.len()
            ),
            Err(e) => tracing::warn!("couldn't record the thread's background work: {e:#}"),
        }
    }

    /// Take up the background work an earlier process of this thread
    /// recorded as it stopped ([`Self::record_interrupted_background`]):
    /// each agent goes on with [`CONTINUATION`], unless it ran in another
    /// mode than the thread now has; the model is told of an agent not
    /// continued, as of a finished one, and of the commands that stopped.
    /// Taken from the store as it is read, so it is taken up once.
    pub(super) async fn take_up_interrupted_background(&mut self) {
        use koda_state::thread_store::ThreadStore;
        let taken = self
            .thread
            .db
            .take_metadata(&self.thread.id, INTERRUPTED_BACKGROUND_KEY)
            .await;
        let record = match taken {
            Ok(Some(text)) => serde_json::from_str::<Interrupted>(&text),
            Ok(None) => return,
            Err(e) => {
                tracing::warn!("couldn't read the thread's interrupted background work: {e:#}");
                return;
            }
        };
        let record = match record {
            Ok(record) => record,
            Err(e) => {
                tracing::warn!("the thread's interrupted background work didn't read: {e}");
                return;
            }
        };
        let mode = self.thread.mode();
        let agents = self.thread.agent.tools.bg_registry.agents();
        for agent in &record.agents {
            let left = |why: String| {
                agents.left_behind(
                    &agent.id,
                    &agent.agent_name,
                    &agent.prompt,
                    agent.thread_id.as_deref(),
                    &why,
                );
            };
            let Some(thread) = &agent.thread_id else {
                left(
                    "Koda's server restarted and stopped this agent before it began work, so \
                     there is nothing to continue. Start it again if it's still needed."
                        .to_string(),
                );
                continue;
            };
            // It would run in its own mode, or the thread's if stricter: a
            // thread now stricter than it ran in would change its calls'
            // mode across the restart, which Codex's recovery doesn't do.
            // Continued, it can't be wider than it ran in.
            let would_run_in = koda_core::trust::TrustMode::clamp(mode, agent.mode);
            if would_run_in != agent.mode {
                tracing::info!(
                    "not continuing background agent {}: it ran in {} mode, the thread is now in {}",
                    agent.id,
                    agent.mode.as_str(),
                    mode.as_str()
                );
                left(format!(
                    "Koda's server restarted and stopped this agent mid-run. It wasn't \
                     continued: it ran in {} mode and the thread is now in {} mode, and a \
                     restart doesn't carry work into another mode. SendMessage to {} continues \
                     it in {} mode, if it's still needed.",
                    agent.mode.as_str(),
                    mode.as_str(),
                    agent.id,
                    mode.as_str()
                ));
                continue;
            }
            let carried = koda_core::thread::CarriedAgent {
                id: agent.id.clone(),
                agent_name: agent.agent_name.clone(),
                prompt: agent.prompt.clone(),
                thread: thread.clone(),
                mode: agent.mode,
            };
            if self
                .thread
                .continue_background_agent(&self.config, &carried, CONTINUATION)
            {
                tracing::info!("continuing background agent {} after a restart", agent.id);
            } else {
                left(format!(
                    "Koda's server restarted and stopped this agent mid-run, and it couldn't \
                     be continued. SendMessage to {} continues it.",
                    agent.id
                ));
            }
        }
        if !record.commands.is_empty() {
            let text = commands_notice(&record.commands);
            if self
                .engine_tx
                .try_send(EngineCommand::Notice { text })
                .is_err()
            {
                tracing::warn!("the thread's input is full; the stopped commands weren't told");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Koda before 0.10.0, stopped for an update, left its agents' threads
    /// as `sessionId`: without them the newer one would start each agent over.
    #[test]
    fn an_older_kodas_agents_keep_their_threads() {
        for field in ["sessionId", "threadId"] {
            let mut agent = serde_json::json!({
                "id": "a1", "agentName": "explore", "prompt": "look", "mode": "auto",
            });
            agent[field] = "child".into();
            let left = serde_json::json!({"agents": [agent]}).to_string();
            let read: Interrupted = serde_json::from_str(&left).unwrap();
            assert_eq!(
                read.agents[0].thread_id.as_deref(),
                Some("child"),
                "{field}"
            );
        }
    }
}
