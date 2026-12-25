//! `session/backgroundTerminals/*` and `agent/list`: what a session's agent
//! runs beside its turns. Background processes outlive the turn that started
//! them, so stopping a turn leaves them running, as Codex's do.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use koda_core::agent::KodaAgent;
use koda_core::tools::bg_process::{BgProcessSnapshot, BgProcessStatus, BgRegistry, OutputLookup};
use koda_protocol::agent::{AgentInfo, AgentListResponse, AgentSource};
use koda_protocol::background::{
    BackgroundAgent, BackgroundTerminal, BackgroundTerminalsCleanResponse,
    BackgroundTerminalsListResponse, BackgroundTerminalsReadResponse,
    BackgroundTerminalsTerminateResponse,
};
use koda_protocol::rpc::ErrorObject;

use crate::session::invalid;

/// `time` in Unix milliseconds.
fn unix_ms(time: SystemTime) -> i64 {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
}

/// The session's running background processes, oldest first.
pub(crate) fn list(agent: &KodaAgent) -> BackgroundTerminalsListResponse {
    let mut data: Vec<(Duration, BackgroundTerminal)> = agent
        .tools
        .bg_registry
        .snapshot()
        .into_iter()
        .filter(|p| p.status == BgProcessStatus::Running)
        .map(|p| {
            (
                p.age,
                BackgroundTerminal {
                    process_id: p.pid.to_string(),
                    command: p.command,
                    description: p.description,
                    // Every background command starts in the project.
                    cwd: agent.project_root.display().to_string(),
                    os_pid: p.pid,
                    // From the clock it started by, not its age: the same
                    // in every list, so `changed` goes out only on a change.
                    started_at: unix_ms(p.started),
                },
            )
        })
        .collect();
    data.sort_by_key(|(age, _)| std::cmp::Reverse(*age));
    let registry = &agent.tools.bg_registry;
    let mut agents: Vec<BackgroundAgent> = registry
        .agents()
        .snapshot()
        .into_iter()
        .filter(|a| a.state == koda_core::tools::bg_agents::AgentState::Running)
        .map(|a| BackgroundAgent {
            waiting_for_approval: a.waiting,
            session_id: a.session_id,
            agent_id: a.id,
            agent_name: a.agent_name,
            prompt: a.prompt,
            mode: a.mode,
            started_at: unix_ms(a.started),
        })
        .collect();
    agents.sort_by_key(|a| a.started_at);
    BackgroundTerminalsListResponse {
        data: data.into_iter().map(|(_, terminal)| terminal).collect(),
        waiting: registry.is_awaited(),
        agents,
    }
}

/// The most of a process's output one read answers with: more than a person
/// scrolls through, and little to send each second while they watch.
const READ_BYTES: usize = 64 * 1024;

/// The end of what process `process_id` printed.
pub(crate) fn read(
    agent: &KodaAgent,
    process_id: &str,
) -> Result<BackgroundTerminalsReadResponse, ErrorObject> {
    let unknown = || invalid(format!("no background process {process_id:?}"));
    let pid: u32 = process_id.parse().map_err(|_| unknown())?;
    match agent.tools.bg_registry.tail_for_the_user(pid, READ_BYTES) {
        Ok((output, truncated)) => Ok(BackgroundTerminalsReadResponse {
            output: Some(output),
            truncated,
        }),
        Err(OutputLookup::NoOutput) => Ok(BackgroundTerminalsReadResponse {
            output: None,
            truncated: false,
        }),
        Err(_) => Err(unknown()),
    }
}

/// Stop the running process `process_id`, and its group, or the agent with
/// that id, for the user.
pub(crate) fn terminate(
    agent: &KodaAgent,
    process_id: &str,
) -> Result<BackgroundTerminalsTerminateResponse, ErrorObject> {
    let registry = &agent.tools.bg_registry;
    if koda_core::tools::bg_agents::BgAgents::is_agent_id(process_id) {
        return Ok(BackgroundTerminalsTerminateResponse {
            terminated: registry.agents().stop_for_the_user(process_id),
        });
    }
    let pid: u32 = process_id
        .parse()
        .map_err(|_| invalid(format!("no background process {process_id:?}")))?;
    Ok(BackgroundTerminalsTerminateResponse {
        terminated: registry
            .snapshot()
            .iter()
            .any(|process| process.pid == pid && stop_process(registry, process)),
    })
}

/// Stop `process` if it is running.
fn stop_process(registry: &BgRegistry, process: &BgProcessSnapshot) -> bool {
    if process.status != BgProcessStatus::Running {
        return false;
    }
    let kill = || registry.kill(process.pid);
    // A sub-agent's own is nothing the session's model waits for.
    if process.spawner.is_some() {
        return kill();
    }
    let what = format!("`{}` (PID {})", process.command, process.pid);
    registry.agents().stopping_for_the_user(what, kill)
}

/// Stop every running one.
pub(crate) fn clean(agent: &KodaAgent) -> BackgroundTerminalsCleanResponse {
    let registry = &agent.tools.bg_registry;
    let processes = registry.snapshot();
    let agents = registry.agents().snapshot();
    let terminated = processes
        .iter()
        .filter(|process| stop_process(registry, process))
        .count()
        + agents
            .iter()
            .filter(|agent| agent.state == koda_core::tools::bg_agents::AgentState::Running)
            .filter(|agent| registry.agents().stop_for_the_user(&agent.id))
            .count();
    BackgroundTerminalsCleanResponse {
        terminated: u32::try_from(terminated).unwrap_or(u32::MAX),
    }
}

/// The sub-agents the session's model can call, by name.
pub(crate) fn list_agents(agent: &KodaAgent) -> AgentListResponse {
    let data =
        koda_core::tools::agent::discover_all_agents(&agent.project_root, agent.tools.koda_home())
            .into_iter()
            .map(|info| AgentInfo {
                source: match info.source {
                    "user" => AgentSource::User,
                    "project" => AgentSource::Project,
                    _ => AgentSource::Builtin,
                },
                name: info.name,
                description: info.description,
            })
            .collect();
    AgentListResponse { data }
}

/// How long a change waits for the rest of its burst before the list goes
/// out: an agent starting records its session and sets its mode a moment
/// later, and clients should hear of it once.
const SETTLE: Duration = Duration::from_millis(50);

/// How often the list is looked at again while something in it runs: a
/// process that exits by itself, and a session's mode that a background
/// agent follows, tell nothing, so they are seen here. The session's own
/// look-in for exits runs as often.
const LOOK_EVERY: Duration = Duration::from_millis(500);

/// Send the session's clients its background list whenever it changes
/// (`session/backgroundTerminals/changed`), and each background agent's
/// end as it happens (`agentEnded`, first, as Claude Code sends a task's
/// `task_notification` before the `background_tasks_changed` that drops
/// it). Runs until the session's agent is gone or the handle is dropped.
pub(crate) fn watch(
    agent: &std::sync::Arc<KodaAgent>,
    sink: std::sync::Arc<crate::session::HostSink>,
) -> tokio_util::task::AbortOnDropHandle<()> {
    let changes = agent.tools.bg_registry.changes();
    let mut changed = changes.subscribe();
    let mut endings = changes.subscribe_endings();
    // Held weakly: the agent's drop is what stops its background work.
    let agent = std::sync::Arc::downgrade(agent);
    tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
        // What the clients last heard: nothing runs, as they assume when a
        // session opens.
        let mut sent = BackgroundTerminalsListResponse::default();
        let mut busy = false;
        loop {
            tokio::select! {
                biased;
                heard = changed.changed() => {
                    if heard.is_err() {
                        return;
                    }
                    // The rest of the burst, then everything it changed.
                    tokio::time::sleep(SETTLE).await;
                    changed.mark_unchanged();
                }
                () = tokio::time::sleep(LOOK_EVERY), if busy => {}
            }
            loop {
                match endings.try_recv() {
                    Ok(ending) => sink.agent_ended(ending),
                    Err(tokio::sync::broadcast::error::TryRecvError::Lagged(missed)) => {
                        tracing::warn!("{missed} background agent ending(s) went untold");
                    }
                    Err(_) => break,
                }
            }
            let Some(agent) = agent.upgrade() else {
                return;
            };
            let now = list(&agent);
            drop(agent);
            busy = !now.data.is_empty() || !now.agents.is_empty() || now.waiting;
            if now != sent {
                sink.background_changed(now.clone());
                sent = now;
            }
        }
    }))
}
