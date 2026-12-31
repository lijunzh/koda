//! Sub-agent invocation and lifecycle management.
//!
//! Extracted from `tool_dispatch.rs` — handles `InvokeAgent` execution,
//! worktree provisioning, and sub-agent caching.
//! Each sub-agent gets its own thread, provider, and (optionally) worktree
//! for isolation. Results are cached by `(agent_name, prompt_hash)`.

use crate::config::AgentIsolation;
use crate::engine::EngineEvent;
use crate::memory;
use crate::prompt::build_system_prompt;
use crate::tools::ToolRegistry;
use crate::trust::{TrustMode, derive_child_trust};
use crate::turn_context::ToolExecutionContext;
use koda_state::db::Role;
use koda_state::thread_store::ThreadStore;

use anyhow::{Context, Result};
use koda_sandbox::{CwdProvider, GitWorktreeProvider, WorkspaceProvider};

use std::sync::atomic::{AtomicU32, Ordering};
use tokio_util::sync::CancellationToken;

/// Process-wide allocator for sub-agent invocation IDs.
///
/// Phase E of #996. Each `execute_sub_agent` call (foreground or
/// background) draws a fresh id; that id becomes the **spawner tag**
/// for any background work this sub-agent registers, and is the key
/// used to cancel that work when the sub-agent exits.
///
/// Top-level inference uses `None` (no invocation id). Sub-agents at
/// any nesting depth use `Some(N)`.
///
/// `u32::MAX` invocations is comfortably more than any single Code
/// Puppy thread needs; we don't bother with wrap-around handling.
/// Starts at 1 so `0` can stay reserved for "unset" should the type
/// ever change.
static NEXT_INVOCATION_ID: AtomicU32 = AtomicU32::new(1);

/// Allocate a fresh invocation id. See [`NEXT_INVOCATION_ID`].
pub(crate) fn next_invocation_id() -> u32 {
    NEXT_INVOCATION_ID.fetch_add(1, Ordering::Relaxed)
}

/// Parse the **required** `agent_name` field out of an `InvokeAgent`
/// argument object.
///
/// **#1232 §5**: extracted from `execute_sub_agent` so the missing-
/// field / wrong-type / empty-string / unknown-agent branches can be
/// unit-tested without spinning up the full sub-agent dispatch
/// plumbing. The schema declares `agent_name` required (see
/// `tools/agent.rs::definitions`) but schema compliance is best-
/// effort across LLMs. Pre-fix the field silently defaulted to
/// `"task"` (`unwrap_or("task")`) so every InvokeAgent call routed
/// to the generic worker even when the model's prompt was written
/// for a specialist ("Rust code architect", "security specialist",
/// etc. — see the bug-review thread that opened the issue: 10/10
/// calls omitted the field).
///
/// On any failure the error message lists the available agents
/// (discovered via `tools::agent::discover_all_agents`) so the model
/// can self-correct on the next turn. Discovery is project-aware
/// (built-in → user → project precedence), so a project that adds
/// custom agents under `<root>/.koda/agents/` sees them in the hint too.
///
/// Accepts only non-empty strings. Missing, null, empty, wrong-type,
/// and unknown-agent cases all bail with actionable text.
pub(crate) fn parse_agent_name_required(
    args: &serde_json::Value,
    project_root: &std::path::Path,
    koda_home: Option<&std::path::Path>,
) -> anyhow::Result<String> {
    let raw = match args.get("agent_name") {
        Some(serde_json::Value::String(s)) => s,
        Some(serde_json::Value::Null) | None => {
            anyhow::bail!(
                "InvokeAgent: 'agent_name' is required \u{2014} no default. {hint}",
                hint = available_agents_hint(project_root, koda_home),
            );
        }
        Some(other) => {
            let kind = match other {
                serde_json::Value::Null => "null",
                serde_json::Value::Bool(_) => "a boolean",
                serde_json::Value::Number(_) => "a number",
                serde_json::Value::Array(_) => "an array",
                serde_json::Value::Object(_) => "an object",
                serde_json::Value::String(_) => unreachable!("matched above"),
            };
            anyhow::bail!(
                "InvokeAgent: 'agent_name' must be a string, got {kind}. {hint}",
                hint = available_agents_hint(project_root, koda_home),
            );
        }
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        anyhow::bail!(
            "InvokeAgent: 'agent_name' must be a non-empty string. {hint}",
            hint = available_agents_hint(project_root, koda_home),
        );
    }
    Ok(trimmed.to_string())
}

/// Build the "Available agents: ..." suffix used by
/// `parse_agent_name_required`'s error messages.
///
/// Lists every discovered agent's name plus `fork` (the special
/// context-inheriting pseudo-agent that doesn't appear in discovery
/// because it isn't a real agent file). Sorted, comma-separated, so
/// the model gets a stable hint string it can copy-paste from.
fn available_agents_hint(
    project_root: &std::path::Path,
    koda_home: Option<&std::path::Path>,
) -> String {
    let mut names: Vec<String> = crate::tools::agent::discover_all_agents(project_root, koda_home)
        .into_iter()
        .map(|a| a.name)
        .collect();
    // `fork` is dispatched specially in `execute_sub_agent` and is
    // never a real agent on disk — surface it here so the model knows
    // it's a valid choice for context-inheriting work.
    names.push("fork".to_string());
    names.sort();
    names.dedup();
    if names.len() == 1 {
        // Should be unreachable in practice (built-ins always present)
        // but be defensive.
        format!("Available agent: {}.", names[0])
    } else {
        format!(
            "Available agents (call ListAgents for descriptions): {}.",
            names.join(", "),
        )
    }
}

/// Execute a sub-agent in its own isolated event loop.
///
/// When `parent_cache` is provided, the sub-agent shares the parent's
/// file-read cache so reads by one agent benefit all others.
///
/// Results are cached in `sub_agent_cache` keyed by `(agent_name, prompt_hash)`.
/// On cache hit, returns immediately without any LLM calls.
///
/// **#1265 item 4 PR-3**: takes the parent's [`ToolExecutionContext`]
/// instead of 11 individual ambient args. The parent's `tools` field
/// is intentionally unused — sub-agents construct their own
/// `sub_tools` registry from `sub_config.allowed_tools`.
/// What a sub-agent takes from the agent that starts it. A blocking call
/// borrows it from the turn ([`Parent::of`]); a background agent, which
/// outlives the turn, from values its task owns.
pub(crate) struct Parent<'a> {
    pub project_root: &'a std::path::Path,
    pub config: &'a crate::config::KodaConfig,
    pub db: &'a koda_state::db::Database,
    pub thread_id: &'a str,
    pub sink: &'a dyn crate::engine::EngineSink,
    pub cancel: CancellationToken,
    pub sub_agent_cache: &'a crate::sub_agent_cache::SubAgentCache,
    pub bg_agents: &'a std::sync::Arc<crate::child_agent::ChildAgentRegistry>,
    /// The thread's agents table, where a blocking run's mailbox and stop
    /// are held for a client ([`crate::tools::bg_agents::BgAgents::hold_blocking`]).
    pub agents: std::sync::Arc<crate::tools::bg_agents::BgAgents>,
    pub mode: TrustMode,
    pub thread_allows: &'a crate::trust::ThreadAllows,
    /// Every agent in the thread draws on one `WebSearch` budget, as in
    /// Claude Code.
    pub web_search_budget: std::sync::Arc<crate::tools::web_search::WebSearchBudget>,
    pub caller_spawner: Option<u32>,
    /// Where its approvals go: the thread's client.
    pub approver: Option<std::sync::Arc<dyn crate::approval_flow::Approver>>,
    /// The thread's proxies and what they ask, which a sub-agent's
    /// commands go through as the parent's do.
    pub network: Inherited,
    /// The thread's notes vault: a sub-agent's edits there ask as the
    /// main agent's do.
    pub notes_vault: Option<std::path::PathBuf>,
    /// Which folders are closed to it: its parent's.
    pub folder_access: Option<crate::closed_folders::SharedSource>,
    /// The thread's MCP servers, which a sub-agent's tools include.
    pub mcp: Option<std::sync::Arc<tokio::sync::RwLock<crate::mcp::McpManager>>>,
}

/// What a sub-agent's commands have from the thread's: its egress proxies and
/// the questions they ask, the web addresses that don't, and the time limit for
/// background commands.
#[derive(Clone)]
pub(crate) struct Inherited {
    pub proxy_port: Option<u16>,
    pub socks5_port: Option<u16>,
    pub approvals: std::sync::Arc<crate::network_approval::NetworkApprovals>,
    pub known_addresses: crate::tools::known_addresses::KnownAddresses,
    pub reviews: crate::auto_review::Reviews,
    /// The thread's time limit for background commands, if it has one.
    pub time_limit: Option<std::time::Duration>,
}

impl Inherited {
    pub(crate) fn of(tools: &ToolRegistry) -> Self {
        Self {
            proxy_port: tools.proxy_port(),
            socks5_port: tools.socks5_port(),
            approvals: tools.network_approvals(),
            known_addresses: tools.known_addresses().clone(),
            reviews: tools.reviews().clone(),
            time_limit: tools.bg_registry.time_limit(),
        }
    }

    /// Route `tools`' commands through these proxies, share the known
    /// addresses with it, and give it the limit.
    fn attach(self, tools: ToolRegistry) -> ToolRegistry {
        tools.set_proxy_port(self.proxy_port);
        tools.set_socks5_port(self.socks5_port);
        tools.bg_registry.set_time_limit(self.time_limit);
        tools
            .with_network_approvals(self.approvals)
            .with_known_addresses(self.known_addresses)
            .with_reviews(self.reviews)
    }
}

impl<'a> Parent<'a> {
    /// The turn calling a sub-agent and waiting for it.
    pub(crate) fn of(tx: &ToolExecutionContext<'a>) -> Self {
        let turn = tx.turn;
        Self {
            project_root: turn.project_root,
            config: turn.config,
            db: turn.db,
            thread_id: turn.thread_id,
            sink: turn.sink,
            cancel: turn.cancel.clone(),
            sub_agent_cache: turn.sub_agent_cache,
            bg_agents: turn.bg_agents,
            agents: std::sync::Arc::clone(turn.tools.bg_registry.agents()),
            mode: turn.mode,
            thread_allows: turn.thread_allows,
            web_search_budget: turn.tools.web_search_budget(),
            caller_spawner: tx.caller_spawner,
            approver: turn.tools.approver(),
            network: Inherited::of(turn.tools),
            notes_vault: turn.tools.notes_vault(),
            folder_access: turn.tools.folder_access_for_agent(),
            mcp: turn.tools.mcp_manager(),
        }
    }
}

/// A background run's links to its entry in
/// [`crate::tools::bg_agents::BgAgents`].
pub(crate) struct Background {
    /// The agent's id, which its approval requests name.
    pub id: String,
    /// Its loop's command channel, which carries `SendMessage`'s messages.
    pub mailbox: crate::tools::bg_agents::Mailbox,
    /// Set while it waits for an approval, for the background list.
    pub waiting: crate::tools::bg_agents::Waiting,
    /// The agent's thread: filled to continue one, and filled by a new
    /// agent once its thread exists.
    pub thread: crate::tools::bg_agents::ThreadSlot,
    /// Where its loop leaves the messages it read but didn't get to.
    pub unread: crate::tools::bg_agents::Unread,
    /// What was attached to the messages it runs on, read at its first step.
    pub attached: Option<crate::engine::Steer>,
    /// The mode its calls run in, which follows its thread's to a
    /// stricter one, and which the client's list shows.
    pub mode: crate::trust::FollowedMode,
    /// Told when it records its thread or sets its mode, which the
    /// client's list shows.
    pub changes: crate::tools::bg_agents::BgChanges,
}

pub(crate) fn execute_sub_agent<'a>(
    parent: Parent<'a>,
    arguments: &'a str,
    parent_cache: Option<crate::tools::FileReadCache>,
    parent_sandbox_policy: &'a koda_sandbox::SandboxPolicy,
    parent_tool_call_id: Option<&'a str>,
    background: Option<&'a Background>,
) -> impl std::future::Future<Output = Result<String>> + Send + 'a {
    // The sub-agent runs on a token of its own, a child of the caller's:
    // stopping the caller's turn stops it, and stopping it ("No, and stop"
    // at one of its approvals) leaves the caller's turn running, as Codex's
    // `cancel` ends only the asking thread's turn.
    let mut parent = parent;
    let caller = parent.cancel.clone();
    parent.cancel = caller.child_token();
    // The sub-agent's last `ChildTaskUpdate` says how it ended, as Codex's
    // collab item does, so a client can drop its row on that event. Sent
    // here, once the run has returned whichever way it did; a cache hit
    // registers nothing and sends nothing.
    let cancel = parent.cancel.clone();
    let ended: EndedSlot = Default::default();
    // Whether the run reached its own thread, whose turn then ends here.
    let thread_started: ThreadStarted = Default::default();
    let sink = parent.sink;
    let run = run_sub_agent(
        parent,
        arguments,
        parent_cache,
        parent_sandbox_policy,
        parent_tool_call_id,
        ended.clone(),
        thread_started.clone(),
        background,
    );
    async move {
        let result = match run.await {
            // Stopped on its own, not with the caller's turn: say so, as
            // Codex reports the child's turn interrupted.
            Ok(output) if stopped_with_turn(&output) && !caller.is_cancelled() => {
                Ok(output.replacen(CANCELLED_BY_PARENT, STOPPED, 1))
            }
            result => result,
        };
        if let Some(emitter) = ended.lock().take() {
            use crate::child_agent::AgentStatus;
            emitter.send(match &result {
                _ if cancel.is_cancelled() => AgentStatus::Cancelled,
                // The full output is the `InvokeAgent` result; the event,
                // which is stored, carries its start.
                Ok(output) => AgentStatus::Completed {
                    summary: output.chars().take(ENDED_SUMMARY_CHARS).collect(),
                },
                Err(e) => AgentStatus::Errored {
                    error: format!("{e:#}"),
                },
            });
        }
        if *thread_started.lock() {
            sink.emit_from(
                parent_tool_call_id,
                EngineEvent::SubAgentEnd {
                    reason: match &result {
                        _ if cancel.is_cancelled() => crate::engine::TurnEndReason::Cancelled,
                        Ok(_) => crate::engine::TurnEndReason::Complete,
                        Err(e) => crate::engine::TurnEndReason::Error {
                            message: format!("{e:#}"),
                        },
                    },
                },
            );
        }
        result
    }
}

/// What a sub-agent returns when it was stopped with the turn that called it,
/// followed by where its work is, if it left some in a worktree.
const CANCELLED_BY_PARENT: &str = "[cancelled by parent]";

/// Whether `output` is of a sub-agent that was stopped with the turn that
/// called it.
pub(crate) fn stopped_with_turn(output: &str) -> bool {
    output
        .strip_prefix(CANCELLED_BY_PARENT)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("\n\n"))
}

/// What it returns when it alone was stopped: at one of its approvals, or
/// by a client (`turn/interrupt` to its thread).
const STOPPED: &str = "[stopped: the user stopped this agent (at one of its approvals, or from its thread's view); it did not finish]";

/// Where [`run_sub_agent`] leaves its status emitter once it registers.
type EndedSlot = std::sync::Arc<parking_lot::Mutex<Option<crate::child_agent::ChildStatusEmitter>>>;

/// Set once a sub-agent's run has its own thread ([`EngineEvent::SubAgentThread`]).
type ThreadStarted = std::sync::Arc<parking_lot::Mutex<bool>>;

/// How much of a sub-agent's output its final `ChildTaskUpdate` carries.
const ENDED_SUMMARY_CHARS: usize = 200;

/// What a sub-agent runs with: its config, its own thread, provider,
/// workspace, tools and prompt. Built once per run by [`prepare`].
pub(crate) struct Prepared {
    pub sub_config: crate::config::KodaConfig,
    pub max_turns: u32,
    pub sub_thread: String,
    pub memory_context: Option<String>,
    pub provider: Box<dyn crate::providers::LlmProvider + Send + Sync>,
    pub workspace: Box<dyn WorkspaceProvider + Send + Sync>,
    pub effective_root: std::path::PathBuf,
    pub tools: ToolRegistry,
    pub tool_defs: Vec<crate::providers::ToolDefinition>,
    /// The MCP tools its model finds through tool search, as a turn's.
    pub deferred_tools: Vec<String>,
    pub system_prompt: String,
}

/// How a sub-agent's setup ended.
pub(crate) enum Setup {
    /// Ready to run.
    Ready(Box<Prepared>),
    /// It can't start: the marker the caller returns as the result.
    Failed(String),
}

/// Where a sub-agent's config comes from.
pub(crate) enum Persona {
    /// `fork`: the parent's, at the parent's runtime trust.
    Fork,
    /// Its agent file's, clamped to the parent's runtime trust.
    Named,
    /// One its caller built, used as it is: the reviewer's
    /// ([`crate::review::reviewer_config`]).
    Given(Box<crate::config::KodaConfig>),
}

/// Set up a sub-agent's run: its config (forked from the parent's, loaded
/// from its agent file with trust clamped to the parent's runtime mode, or
/// given), its thread (new, or a background agent's own to continue), its
/// workspace, its tool registry and tools, and its system prompt. One place,
/// so the run that uses it can move to the main loop.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn prepare(
    persona: Persona,
    agent_name: &str,
    prompt: &str,
    parent_config: &crate::config::KodaConfig,
    mode: TrustMode,
    project_root: &std::path::Path,
    db: &koda_state::db::Database,
    parent_thread_id: &str,
    resume_thread: Option<String>,
    background: Option<&Background>,
    notes_vault: Option<std::path::PathBuf>,
    folder_access: Option<crate::closed_folders::SharedSource>,
    sink: &dyn crate::engine::EngineSink,
    sub_agent_cache: &crate::sub_agent_cache::SubAgentCache,
    parent_sandbox_policy: &koda_sandbox::SandboxPolicy,
    web_search_budget: std::sync::Arc<crate::tools::web_search::WebSearchBudget>,
    network: Inherited,
    parent_cache: Option<crate::tools::FileReadCache>,
    mcp: Option<std::sync::Arc<tokio::sync::RwLock<crate::mcp::McpManager>>>,
    cancel: &CancellationToken,
) -> Result<Setup> {
    let is_fork = matches!(persona, Persona::Fork);
    if matches!(persona, Persona::Named) {
        learn_named_model(project_root, parent_config, agent_name, cancel).await;
    }
    let (sub_config, max_turns, isolation) =
        resolve_config(persona, agent_name, parent_config, mode, project_root)?;
    // Only as it starts, as in Claude Code: one that goes on has a conversation
    // to answer from if its MCP server is gone, and a fork has its parent's.
    if !is_fork && resume_thread.is_none() {
        refuse_without_tools(agent_name, &sub_config, mcp.as_ref()).await?;
        if let Some(message) = crate::tools::catalog::denied_names_warning(&sub_config) {
            sink.emit(EngineEvent::Warn { message });
        }
    }

    let sub_thread = start_thread(
        db,
        &sub_config,
        project_root,
        parent_thread_id,
        resume_thread,
        background,
        is_fork,
    )
    .await?;

    db.insert_message(&sub_thread, &Role::User, Some(prompt), None, None, None)
        .await?;

    let closed = crate::closed_folders::now(
        folder_access.as_ref(),
        project_root,
        sub_config.koda_home.as_deref(),
    )
    .await?;
    // The same blocks the main agent's request opens with, the
    // instruction files' and the notes vault's, unless the agent skips
    // memory.
    let memory_context = if sub_config.skip_memory {
        None
    } else {
        crate::prompt::memory_context_with_vault(
            &memory::load_open(
                project_root,
                sub_config.koda_home.as_deref(),
                &crate::closed_folders::opens(&closed),
            )?,
            notes_vault.as_deref(),
        )
    };

    let provider = crate::providers::create_provider(&sub_config.provider_settings());
    // What the model is: the parent's findings when it runs the parent's
    // model, as a Codex sub-agent shares its parent's model info; otherwise
    // its own provider's answer, as the main thread's is asked.
    let mut sub_config = sub_config;
    if !sub_config.inherit_model_facts(parent_config) {
        let asked = Box::pin(sub_config.query_and_apply_capabilities(provider.as_ref()));
        let answered = crate::inference_helpers::finish_unless_cancelled(asked, cancel).await;
        if answered.is_none() {
            return Ok(Setup::Failed(CANCELLED_BY_PARENT.to_string()));
        }
    }
    let (workspace, effective_root) = match provision_workspace(
        &sub_config,
        isolation,
        project_root,
        agent_name,
        &sub_thread,
        sink,
    )
    .await
    {
        std::ops::ControlFlow::Continue(provisioned) => provisioned,
        std::ops::ControlFlow::Break(marker) => {
            sub_agent_cache.put(agent_name, prompt, &marker);
            return Ok(Setup::Failed(marker));
        }
    };
    let effective_root_ref = effective_root.as_path();

    let tools = ToolWiring {
        parent_sandbox_policy,
        web_search_budget,
        network,
        parent_cache,
        notes_vault,
        folder_access: folder_access.clone(),
        mcp,
    }
    .build(&sub_config, &effective_root, provider.as_ref());
    let (tool_defs, deferred_tools, mcp_instructions, deferred_note) =
        tool_definitions(&tools, &sub_config).await;
    let env = crate::prompt::EnvironmentInfo {
        project_root: effective_root_ref,
        project_name: sub_config
            .project
            .as_ref()
            .map(|project| project.name.as_str()),
        model: &sub_config.model,
        platform: std::env::consts::OS,
        koda_home: sub_config.koda_home.as_deref(),
    };
    let mut system_prompt = build_system_prompt(
        &instructions_for(&sub_config.system_prompt, effective_root != project_root),
        &env,
        false, // no person answers a sub-agent
        // but its requests to leave the sandbox ask in the main thread
        sink.can_ask(),
        &tools.skill_registry,
        &tool_defs,
    );
    system_prompt.push_str(&mcp_instructions);
    system_prompt.push_str(&deferred_note);
    if sub_config.searches_through_shell() {
        system_prompt = crate::shell_search::adapt_prompt(&system_prompt);
    }
    if let Some(project) = &sub_config.project {
        system_prompt.push_str(&project.section());
    }
    Ok(Setup::Ready(Box::new(Prepared {
        sub_config,
        max_turns,
        sub_thread,
        memory_context,
        provider,
        workspace,
        effective_root,
        tools,
        tool_defs,
        deferred_tools,
        system_prompt,
    })))
}

/// Ask the Models API for the newest Claude models if the agent's file names one
/// by an alias, as a thread does before it resolves its own; not for an agent
/// on another provider, which is refused. A stop doesn't wait for the answer.
async fn learn_named_model(
    project_root: &std::path::Path,
    parent_config: &crate::config::KodaConfig,
    agent_name: &str,
    cancel: &CancellationToken,
) {
    use crate::config::KodaConfig;
    let home = parent_config.koda_home.as_deref();
    let alias = KodaConfig::load_agent_json_in(project_root, home, agent_name)
        .ok()
        .and_then(|agent| agent.model)
        .is_some_and(|model| crate::model_alias::follows_models_api(&model));
    if alias && KodaConfig::for_sub_agent(parent_config, project_root, agent_name).is_ok() {
        let asked = crate::model_alias::ensure_live_claude_ids();
        crate::inference_helpers::finish_unless_cancelled(asked, cancel).await;
    }
}

/// A sub-agent's config, by where it comes from: forked from the parent's,
/// loaded from its agent file with trust clamped to the parent's runtime
/// mode, or given. With its turn cap and isolation.
fn resolve_config(
    persona: Persona,
    agent_name: &str,
    parent_config: &crate::config::KodaConfig,
    mode: TrustMode,
    project_root: &std::path::Path,
) -> Result<(crate::config::KodaConfig, u32, AgentIsolation)> {
    // A fork inherits the parent's config; a named agent starts from it too
    // and takes its persona and the model settings it names from its agent
    // file (`KodaConfig::for_sub_agent`), as a Codex spawned agent's config
    // is its parent's with the role on top. An agent naming another
    // provider, endpoint or model gets that model's settings; model names
    // aren't portable across providers ("gemini-2.0-flash" means nothing on
    // Anthropic), so an agent naming a provider takes its model from there.
    //
    // #1135: per-agent turn cap. Computed alongside `sub_config`
    // because for non-fork agents we need the **raw** JSON to
    // distinguish "explicit max_iterations" from "defaulted to 200
    // in `KodaConfig::for_agent_invocation`". A tuple return keeps
    // both values in scope without a redundant disk read.
    let is_fork = matches!(persona, Persona::Fork);
    let result = if let Persona::Given(config) = persona {
        let max_turns = config.max_iterations;
        (*config, max_turns, AgentIsolation::None)
    } else if is_fork {
        // Fork inherits the parent config verbatim, *except* for
        // trust — which must come from the **runtime** mode
        // (see `derive_child_trust` doc).
        //
        // **#1022 B17**: was `debug_assert!`, which is *compiled
        // out* in release builds. The fork-trust invariant is a
        // security-relevant property (a future change that
        // accidentally narrowed/widened trust between the clone
        // and use would silently ship). Promoted to `assert!`
        // — the runtime cost is a single enum equality check, so
        // there's no reason to weaken the guarantee for release.
        //
        // **#1022 B19**: pre-fix asserted `cfg.trust ==
        // parent_config.trust` after a clone, which checked the
        // wrong thing — `parent_config.trust` is the *startup*
        // value of the trust mode and ignores `/safe`/`/auto`
        // toggles. The actual invariant is "fork runs at the
        // parent's *runtime* trust", and the runtime mode is
        // `mode`. Now we explicitly write `cfg.trust` from
        // `derive_child_trust(mode, mode)` (= `mode`) and
        // assert against `mode`. The clone-then-overwrite
        // pattern is intentional: keeps the rest of
        // `parent_config` (model, base_url, system prompt
        // overrides, ...) verbatim while making the trust
        // derivation explicit and uniform with the named path.
        let mut cfg = parent_config.clone();
        cfg.trust = derive_child_trust(mode, mode);
        assert!(
            cfg.trust == mode,
            "fork must inherit parent's runtime trust mode exactly"
        );
        // Forks inherit the parent's cap (parent could be top-level
        // koda at 200 or another sub-agent at 30). We don't impose
        // the sub-agent default on a fork because the model is
        // continuing the parent's work, not starting a fresh task.
        let max_turns = cfg.max_iterations;
        (cfg, max_turns, AgentIsolation::None)
    } else {
        // Load the raw JSON first to see what the agent explicitly set.
        let raw = crate::config::KodaConfig::load_agent_json_in(
            project_root,
            parent_config.koda_home.as_deref(),
            agent_name,
        )
        .with_context(|| format!("Failed to load sub-agent: {agent_name}"))?;

        // The parent's config with the agent file over it, as Codex builds
        // a spawned agent's from its parent's turn: the thread's provider,
        // model, effort and config-file settings, unless the agent names
        // its own (`KodaConfig::for_sub_agent`).
        let mut cfg =
            crate::config::KodaConfig::for_sub_agent(parent_config, project_root, agent_name)
                .with_context(|| format!("Failed to load sub-agent: {agent_name}"))?;

        // Inherit trust: child can never exceed parent's *runtime*
        // trust (#845, #1022 B19). Same pattern as Codex's
        // `apply_spawn_agent_runtime_overrides()` which copies the
        // parent's runtime sandbox_policy onto the child.
        //
        // **#1022 B19**: pre-fix used `parent_config.trust` as the
        // ceiling. That field is the *startup* trust value;
        // `cycle_trust`/`set_trust` mutate the SharedTrustMode
        // atomic but never the config field. So a user who
        // started in Auto and hit `/safe` would get sub-agents
        // clamped against the stale Auto, allowing the child to
        // run with broader privileges than the parent's *current*
        // mode. Real escalation. The runtime mode is `mode`,
        // threaded through `execute_one_tool` from the inference
        // loop — that's the only authoritative value. The helper
        // `derive_child_trust` exists to make this antipattern
        // greppable (see its doc).
        //
        // **#1246**: `cfg.trust` here is the agent's **declared**
        // mode, sourced from the optional `"trust"` field in agent
        // JSON (defaults to `Safe` for back-compat with pre-#1246
        // agent files). The built-in `explore` agent
        // declares `"trust": "plan"` so it gets kernel-enforced
        // read-only via the sandbox — strictly stronger than the
        // soft `disallowed_tools` gate (which a creative model
        // could try to bash around via `cat > foo`).
        //
        // **The parallel-fan-out invariant** (the architectural
        // payoff of #1246): two or more sub-agents that BOTH end
        // up with `effective == Plan` cannot mutate any file by
        // construction. So a parent can fan out N read-only
        // sub-agents simultaneously WITHOUT git worktrees, WITHOUT
        // copy-on-write filesystems, and WITHOUT any conflict-
        // resolution machinery — the absence of writes IS the
        // conflict-prevention. This property is load-bearing for
        // any future bg-dispatch scheduler that wants to widen
        // fan-out aggressively for `explore`/`plan`-style agents.
        // The pinning test for this invariant lives in
        // `config.rs::agent_json_trust_interacts_with_derive_child_trust_correctly`.
        let child_trust = cfg.trust;
        cfg.trust = derive_child_trust(mode, cfg.trust);
        if cfg.trust != child_trust {
            tracing::info!(
                agent = agent_name,
                parent = %mode,
                child = %child_trust,
                effective = %cfg.trust,
                "sub-agent trust clamped to match parent",
            );
        }

        // #1135: read from the **raw** JSON so we can tell
        // "explicit `max_iterations: N`" apart from "defaulted
        // to 200 by `KodaConfig::for_agent_invocation`". Without
        // this distinction every sub-agent would inherit the
        // 200 default and the gemini-pattern fix would do
        // nothing for the agents that triggered #1135 (which
        // don't set the field).
        // An agent file's `max_iterations`, as Claude Code's `maxTurns`;
        // without one, the main loop's limit (no sub-agent default, as in
        // both Claude Code and Codex).
        let max_turns = raw.max_iterations.unwrap_or(cfg.max_iterations);
        (cfg, max_turns, raw.isolation)
    };
    Ok(result)
}

/// The thread a sub-agent runs in: the one it resumes, or a new one with
/// the parent's history copied in for a fork.
async fn start_thread(
    db: &koda_state::db::Database,
    sub_config: &crate::config::KodaConfig,
    project_root: &std::path::Path,
    parent_thread_id: &str,
    resume_thread: Option<String>,
    background: Option<&Background>,
    is_fork: bool,
) -> Result<String> {
    // As for any thread: opened later by its id, it goes on there, in its
    // own mode, and its history to no other provider. Before a fork copies
    // any in.
    let store_settings = async |sid: &str| {
        let provider = sub_config.provider_type.to_string();
        db.set_thread_model(sid, &provider, &sub_config.base_url, &sub_config.model)
            .await?;
        db.set_thread_mode(sid, sub_config.trust.as_str()).await?;
        let effort = sub_config.model_settings.reasoning_effort.as_deref();
        db.set_metadata(
            sid,
            koda_state::thread_store::EFFORT_KEY,
            effort.unwrap_or(""),
        )
        .await
    };
    let sub_thread = if let Some(sid) = resume_thread {
        store_settings(&sid).await?;
        sid
    } else {
        let sid = db
            .create_thread_from(
                &sub_config.agent_name,
                project_root,
                &koda_state::thread_store::ThreadOrigin {
                    source: Some(koda_state::thread_store::source::SUB_AGENT.to_string()),
                    parent_thread_id: Some(parent_thread_id.to_string()),
                    ..Default::default()
                },
            )
            .await?;
        store_settings(&sid).await?;
        db.set_metadata(
            &sid,
            koda_state::thread_store::PARENT_THREAD_KEY,
            parent_thread_id,
        )
        .await?;
        // From here the sub-agent's lines are its own thread's.
        tracing::Span::current().record("thread_id", sid.as_str());
        // Fork: copy parent conversation history into the new thread.
        //
        // **#1022 B20**: was a per-row loop — N×(`insert_message`
        // + `mark_message_complete` for assistant rows), each
        // call its own fsync, on the synchronous fork hot path.
        // For a 200-message parent that's ~600 round-trips and
        // hundreds of ms of disk wait. Now a single transaction
        // via `copy_messages_into_thread` (one fsync at COMMIT,
        // `completed_at` written inline for assistant rows).
        if is_fork {
            let parent_history = db.load_context(parent_thread_id).await?;
            db.copy_messages_into_thread(&sid, &parent_history).await?
        }
        if let Some(background) = background {
            *background.thread.lock() = Some(sid.clone());
            background.changes.notify();
        }
        sid
    };
    Ok(sub_thread)
}

/// The sub-agent's workspace, provisioned: the folder it works in. A
/// failure to isolate a sub-agent that needs it is the marker to return as
/// its result.
async fn provision_workspace(
    sub_config: &crate::config::KodaConfig,
    isolation: AgentIsolation,
    project_root: &std::path::Path,
    agent_name: &str,
    sub_thread: &str,
    sink: &dyn crate::engine::EngineSink,
) -> std::ops::ControlFlow<String, (Box<dyn WorkspaceProvider + Send + Sync>, std::path::PathBuf)> {
    // A sub-agent writes in the project, like the main agent and like
    // Claude Code's and Codex's sub-agents, so its edits land where the user
    // expects; what would ask for the main agent asks for it too. An
    // agent that asks for a worktree (`isolation`) gets one instead. Where a
    // worktree is needed and can't be had, the sub-agent doesn't start: the
    // project is no substitute.
    let needs_isolation = needs_worktree(sub_config.trust, isolation);
    // Phase 1 of #1022: explicit `+ Send + Sync` on the trait object.
    // The supertrait bound `WorkspaceProvider: Send + Sync` constrains
    // *implementors*, but Rust trait objects don't auto-inherit those
    // bounds — `Box<dyn WorkspaceProvider>` is `!Send` without the
    // explicit annotation, which makes the whole `execute_sub_agent`
    // future `!Send` and unspawnable.
    let workspace: Box<dyn WorkspaceProvider + Send + Sync> = if needs_isolation {
        // Koda's worktrees folder, outside the project, as Codex keeps
        // its worktrees; a missing config folder fails provisioning.
        let worktrees_root = sub_config
            .koda_home
            .as_deref()
            .map(|dir| dir.join("worktrees"))
            .unwrap_or_default();
        Box::new(GitWorktreeProvider::new(
            project_root,
            worktrees_root,
            agent_name,
        ))
    } else {
        Box::new(CwdProvider::new(project_root))
    };
    let effective_root = match workspace.provision(sub_thread).await {
        Ok(path) => {
            if path != project_root {
                sink.emit(EngineEvent::Info {
                    message: format!("  \u{1f333} {agent_name}: isolated in {}", path.display()),
                });
            }
            path
        }
        Err(e) if needs_isolation => {
            // **#1022 B21**: pre-fix this branch silently fell
            // back to `project_root.to_path_buf()`. With write
            // tools requested, that drops the sub-agent into
            // the parent's unisolated working tree — two
            // parallel sub-agents would race on the same
            // files, exactly the corruption mode the workspace
            // provider exists to prevent. Worse, the only
            // signal was a `tracing::warn!` invisible to most
            // headless / TUI runs.
            //
            // Now: short-circuit with a structural-failure
            // marker (same `[ERROR:` shape as the iteration-cap
            // marker from B18) so the parent agent sees the
            // failure as a sub-agent result and can adapt
            // (retry without write tools, do the work itself,
            // surface to the user). Also cache it so a
            // verbatim re-dispatch with the same prompt
            // doesn't pay the failed-provision cost twice —
            // mirrors the iteration-cap caching policy.
            let reason = e.to_string();
            tracing::warn!("Workspace provision failed for sub-agent '{agent_name}': {reason}");
            sink.emit(EngineEvent::Info {
                message: format!(
                    "  \u{26a0}\u{fe0f}  {agent_name}: workspace isolation failed, not dispatching ({reason})"
                ),
            });
            let marker = workspace_provision_failure_marker(agent_name, &reason);
            return std::ops::ControlFlow::Break(marker);
        }
        Err(e) => {
            // Read-only sub-agent (no write tools): isolation
            // wasn't requested, so falling back to project_root
            // is the *intended* behavior — there's no
            // race-on-files corruption mode without write
            // tools. Today this branch is unreachable because
            // `CwdProvider::provision` is infallible, but the
            // explicit arm documents intent and survives a
            // future read-only provider that *can* fail.
            tracing::warn!("Workspace provision failed (read-only sub-agent '{agent_name}'): {e}");
            project_root.to_path_buf()
        }
    };
    std::ops::ControlFlow::Continue((workspace, effective_root))
}

/// What the parent lends a sub-agent's tool registry.
struct ToolWiring<'a> {
    parent_sandbox_policy: &'a koda_sandbox::SandboxPolicy,
    web_search_budget: std::sync::Arc<crate::tools::web_search::WebSearchBudget>,
    network: Inherited,
    parent_cache: Option<crate::tools::FileReadCache>,
    notes_vault: Option<std::path::PathBuf>,
    folder_access: Option<crate::closed_folders::SharedSource>,
    mcp: Option<std::sync::Arc<tokio::sync::RwLock<crate::mcp::McpManager>>>,
}

impl ToolWiring<'_> {
    /// The sub-agent's tool registry, rooted where it works.
    fn build(
        self,
        sub_config: &crate::config::KodaConfig,
        effective_root: &std::path::Path,
        provider: &dyn crate::providers::LlmProvider,
    ) -> ToolRegistry {
        let registry = ToolRegistry::with_trust_in(
            effective_root.to_path_buf(),
            sub_config.max_context_tokens,
            sub_config.trust,
            sub_config.koda_home.clone(),
        );
        // Phase 5 PR-4 of #934: compose the parent's effective policy
        // with the child's. Per-field rules in [`SandboxPolicy::compose`]
        // (denies union, allows parent-wins, limits min, trust strictest)
        // ensure the child can never widen the parent's surface — only
        // narrow it. PR-2 installed the child policy verbatim; PR-4
        // makes the install additive over the parent so chains of
        // sub-agents accumulate restrictions monotonically.
        let composed_policy = crate::sandbox::compose_child_policy(
            self.parent_sandbox_policy,
            sub_config.trust,
            effective_root,
        );
        let registry = registry
            .with_sandbox_policy(composed_policy)
            .with_web_search_budget(self.web_search_budget);
        // Through the thread's proxies, as the parent's commands go:
        // no unfiltered network, and an unlisted host asks in the main
        // thread.
        let registry = self.network.attach(registry);
        let registry = match self.parent_cache {
            Some(cache) => registry.with_shared_cache(cache),
            None => registry,
        };
        // `WebSearch` on a Claude model searches with Anthropic's tool.
        registry.set_web_searcher(provider.web_searcher(&sub_config.model_settings));
        registry.set_page_reader(Some(std::sync::Arc::new(
            crate::tools::web_fetch::ModelPageReader::new(sub_config),
        )));
        registry.set_notes_vault(self.notes_vault.clone());
        registry.set_folder_access(self.folder_access.clone());
        // The thread's MCP servers, as Codex's and Claude Code's
        // sub-agents have them: their tools, with each server's
        // instructions in the system prompt.
        if let Some(mcp) = self.mcp {
            registry.set_mcp_manager(mcp);
        }
        registry
    }
}

/// The tools no sub-agent gets, whatever its lists say.
fn withheld_tools() -> Vec<String> {
    // #1022 B7 (revised): sub-agents cannot spawn sub-agents.
    // Period. Originally only `is_fork` blocked `InvokeAgent`,
    // but that left a sharp edge: named sub-agents could call
    // it, the call fell through to a registry stub returning
    // `"InvokeAgent is handled by the inference loop."` with
    // `success=false`, and the model would hallucinate around
    // the bogus error.
    //
    // Allowing real recursion was the alternative considered,
    // but it requires a depth cap (~hundreds of KB of `async
    // fn` state per level), `Box::pin` on a mutually-recursive
    // future, threading `depth: u32` through five functions,
    // and the resulting design has no use case worth the
    // surface area. Codex's default matches (`agents.max_depth`
    // = 1, which its config can raise). The master
    // agent at depth 0 can fire as many parallel/background
    // workers as it wants; workers complete their task and
    // report back. Flat by design.
    //
    // Filtering at the tool-def level keeps the model from
    // ever seeing the tool. The sub-agent dispatch loop also
    // contains a defense-in-depth refusal in case a rogue or
    // scripted model emits `InvokeAgent` or `SpawnAgent`
    // regardless.
    let mut names = vec!["InvokeAgent"];
    // #1325 Phase 5a: SpawnAgent re-maps to InvokeAgent at dispatch
    // time, so it must be denied here too. Without this a sub-agent
    // could call SpawnAgent → tool_dispatch re-maps → execute_sub_agent
    // → unbounded mutual recursion, silently bypassing the flat-design
    // invariant above. Deny both names so the model never sees either.
    names.push("SpawnAgent");
    // #1022 B8: AskUser requires a live `cmd_rx` connected to the
    // user. Sub-agents have a detached channel (foreground sub-agents
    // get `&mut mpsc::channel(1).1` from the parent dispatch path,
    // bg agents get an even more detached one). Filter the tool out
    // entirely so the model never tries to call it. Without this
    // filter the call falls through to the registry stub and the
    // sub-agent gets `"AskUser is handled by the inference loop."`
    // back as a tool result — which the model then dutifully
    // hallucinates around.
    names.push("AskUser");
    // Background agents are the main agent's: a sub-agent has none
    // to message.
    names.push("SendMessage");
    // The next-step box is the turn's, drawn for the user: a
    // sub-agent's work ends in its report to the main agent.
    names.push("WrapUp");
    // A goal is the thread's, kept by its main agent; a sub-agent
    // works on the task it was given.
    names.extend(crate::goal::GOAL_TOOL_NAMES);
    // Other threads are reached through the main agent, whose
    // registry the host gave the way to them; a sub-agent's has none.
    names.extend(["SearchThreads", "ReadThread"]);
    // The user opens a closed folder to the thread they talk to; a sub-agent
    // has what that has.
    names.push(crate::tools::folder_request::NAME);
    // So does what the Mac's own apps keep: the user is told which model reads
    // it, and a sub-agent's can be another.
    names.extend(crate::mac_apps::TOOLS.map(|(name, _)| name));
    // The user's jobs are kept where they talk to Koda.
    names.push(crate::tools::jobs::NAME);
    // So is what goes to their other threads.
    names.extend(crate::tools::thread_messages::NAMES);
    names.into_iter().map(String::from).collect()
}

/// Refuses a sub-agent whose `allowed_tools` names no tool it can have, as
/// Claude Code does: with no tools it could only make up an answer, and the
/// parent would take it for the work.
async fn refuse_without_tools(
    agent_name: &str,
    sub_config: &crate::config::KodaConfig,
    mcp: Option<&std::sync::Arc<tokio::sync::RwLock<crate::mcp::McpManager>>>,
) -> Result<()> {
    let withheld = withheld_tools();
    let Some(mut wrong) = crate::tools::catalog::names_no_tool(mcp, sub_config, &withheld).await
    else {
        return Ok(());
    };
    // Tools of a server that isn't running: nothing is wrong with the file.
    let mut down: Vec<String> = Vec::new();
    if let Some(mcp) = mcp {
        let mcp = mcp.read().await;
        wrong.absent.retain(|entry| {
            let why = crate::tools::catalog::server_named_by(entry, &mcp.server_names())
                .filter(|server| !mcp.is_connected(server))
                .map(|server| mcp.why_not_connected(&server));
            let is_down = why.is_some();
            down.extend(why.filter(|why| !down.contains(why)));
            !is_down
        });
    }
    let nothing_else =
        wrong.unrecognized.is_empty() && wrong.withheld.is_empty() && wrong.absent.is_empty();
    if nothing_else {
        anyhow::bail!(
            "Agent '{agent_name}' wasn't started: it would have no tools, since they come from \
             an MCP server that isn't running. {} That is no reason to change its file. Go on \
             without it, or tell the user, who can start the server again with /mcp reconnect.",
            down.join(" ")
        );
    }
    let mut groups: Vec<String> = [
        ("unrecognized", wrong.unrecognized),
        ("not available to sub-agents", wrong.withheld),
        ("matched no tools in this thread", wrong.absent),
    ]
    .into_iter()
    .filter(|(_, entries)| !entries.is_empty())
    .map(|(what, entries)| format!("{what} [{}]", entries.join(", ")))
    .collect();
    groups.extend(
        down.into_iter()
            .map(|why| why.trim_end_matches('.').to_string()),
    );
    anyhow::bail!(
        "Agent '{agent_name}' wasn't started: it would have no tools. Its allowed_tools \
         resolved to nothing: {}. Fix allowed_tools in the agent's file, or use another agent.",
        groups.join("; ")
    )
}

/// The tool definitions the sub-agent's model sees, the MCP tools found
/// through tool search, and the MCP instructions and deferred-tools note for
/// its system prompt.
async fn tool_definitions(
    tools: &ToolRegistry,
    sub_config: &crate::config::KodaConfig,
) -> (
    Vec<crate::providers::ToolDefinition>,
    Vec<String>,
    String,
    String,
) {
    let mut denied = sub_config.disallowed_tools.clone();
    denied.extend(withheld_tools());
    // Phase E of #996 wired `caller_spawner` through the
    // dispatch layer, so the bg-task tools (ListBackgroundTasks /
    // CancelTask / WaitTask) now correctly scope to the calling
    // sub-agent's own invocation id — a sub-agent only sees
    // bg work *it* spawned. The earlier blanket denylist that
    // hid these tools from sub-agents has been removed.
    tools.set_shell_search(sub_config.searches_through_shell());
    let takes = sub_config.input_modalities();
    tools.set_takes_images(takes.contains(&koda_config::InputModality::Image));
    tools.set_takes_pdfs(takes.contains(&koda_config::InputModality::Pdf));
    // The MCP tools as a turn reads them: the manager waited for, the
    // instructions in the system prompt, deferred behind tool search
    // for a Claude model that searches.
    let mcp =
        crate::tools::catalog::mcp_request(tools.mcp_manager().as_ref(), sub_config, &denied).await;
    let mut defs = tools.builtin_definitions(&sub_config.allowed_tools, &denied);
    defs.extend(mcp.tool_defs);
    if sub_config.searches_through_shell() {
        crate::shell_search::adapt_tool_defs(&mut defs);
    }
    (
        defs,
        mcp.deferred_tools,
        mcp.instructions,
        mcp.deferred_note,
    )
}

#[tracing::instrument(skip_all, fields(agent_name, cached = false, thread_id = tracing::field::Empty))]
#[allow(clippy::too_many_arguments)]
fn run_sub_agent<'a>(
    parent: Parent<'a>,
    arguments: &'a str,
    parent_cache: Option<crate::tools::FileReadCache>,
    // Phase 5 PR-4 of #934: parent's effective sandbox policy. The
    // child policy is composed onto this so the child can only narrow,
    // never widen — see [`koda_sandbox::SandboxPolicy::compose`] for
    // the per-field rules. Pass `&SandboxPolicy::strict_default()`
    // when there is no meaningful parent (top-level invocation).
    parent_sandbox_policy: &'a koda_sandbox::SandboxPolicy,
    // **#1108 P2a**: parent's `InvokeAgent` tool_call_id. The
    // sub-agent's events are persisted to `thread_events` with this
    // id as `parent_tool_call_id`, so the transcript renderer folds
    // them under the parent's `InvokeAgent` tool result.
    parent_tool_call_id: Option<&'a str>,
    ended: EndedSlot,
    thread_started: ThreadStarted,
    background: Option<&'a Background>,
) -> impl std::future::Future<Output = Result<String>> + Send + 'a {
    async move {
        // The parent's `tools` registry is intentionally not bound:
        // sub-agents build their own from `sub_config.allowed_tools`
        // ([`prepare`]).
        let Parent {
            project_root,
            config: parent_config,
            db,
            thread_id: parent_thread_id,
            sink,
            cancel,
            sub_agent_cache,
            bg_agents,
            agents,
            mode,
            thread_allows,
            web_search_budget,
            caller_spawner: parent_spawner,
            approver,
            network,
            notes_vault,
            folder_access,
            mcp,
        } = parent;
        // A background agent being continued works in its own thread again.
        let resume_thread = background.and_then(|b| b.thread.lock().clone());

        // A turn that spent its token budget starts no sub-agent, as Claude
        // Code refuses one once `--max-budget-usd` is reached.
        if sink.turn_budget().is_some_and(|budget| budget.is_spent()) {
            anyhow::bail!(
                "Budget limit reached: this turn has spent its token budget \
                 (turn_token_budget), so no sub-agent can start. Finish with what you have."
            );
        }

        // Phase E of #996: allocate this invocation's id up-front. It
        // becomes the `caller_spawner` for every tool call inside
        // this sub-agent's loop, AND the `spawner` tag the cleanup
        // hook below uses to reap any orphaned bg work.
        let my_invocation_id = next_invocation_id();
        let args: serde_json::Value = serde_json::from_str(arguments)?;
        // **#1232 §5**: `agent_name` is a required field. Pre-fix the
        // dispatcher used `args["agent_name"].as_str().unwrap_or("task")`,
        // which silently routed every missing-field call to the
        // generic worker even when the model's prompt was written for
        // a specialist ("Rust code architect", "security specialist",
        // ...). The bug-review thread that opened the issue showed
        // 10/10 InvokeAgent calls hit this path.
        //
        // Validation is extracted into a free function so the
        // missing / wrong-type / empty / bad-name branches can be
        // unit-tested without spinning up the full dispatch
        // plumbing. The error message lists available agents so the
        // model can self-correct on the next turn.
        let agent_name_owned =
            parse_agent_name_required(&args, project_root, parent_config.koda_home.as_deref())?;
        let agent_name = agent_name_owned.as_str();
        tracing::Span::current().record("agent_name", agent_name);
        let prompt = args["prompt"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing 'prompt'"))?;
        let is_fork = agent_name == "fork";

        // Emit `SubAgentStart` before the cache lookup, so the parent's
        // sink observes the dispatch whether it resolves from the cache
        // or runs the loop. headless clients (and the e2e tests in
        // `e2e_agent_test.rs`) rely on it as the canonical "a sub-agent
        // was just dispatched" signal.
        sink.emit_from(
            parent_tool_call_id,
            EngineEvent::SubAgentStart {
                agent_name: agent_name.to_string(),
            },
        );

        // Cache lookup before anything else: a hit emits its Info on the
        // parent's sink and skips the registry, the worktree and the
        // provider call (`test_sub_agent_cache_hit_skips_llm` asserts
        // both).
        if background.is_none()
            && let Some(cached) = sub_agent_cache.get(agent_name, prompt)
        {
            sink.emit_from(
                parent_tool_call_id,
                EngineEvent::Info {
                    message: format!("  \u{26a1} {agent_name}: cache hit, skipping LLM call"),
                },
            );
            tracing::Span::current().record("cached", true);
            return Ok(cached);
        }
        // Register the sub-agent in the shared `ChildAgentRegistry` so
        // the TUI overlay can render its row (#1232: a sub-agent that
        // ran for 1009 s with no progress signal). The guard is held
        // until this function returns, on success, a `?`-bubbled error
        // or a panic, and its `Drop` removes the entry; without RAII an
        // error path would leave a phantom "running" row.
        //
        // The cache-hit early-return above intentionally skips this: a
        // cache hit returns in microseconds, far below the overlay's
        // render cadence.
        let (fg_emitter, _fg_guard) =
            bg_agents.register_fg_with_emitter(agent_name, prompt, &cancel, parent_spawner);
        // Push `Pending` immediately so the overlay row appears
        // before the LLM call. Sending it explicitly (rather than
        // relying on the channel's initial value) means every
        // consumer that reads the event queue sees the transition.
        fg_emitter.send(crate::child_agent::AgentStatus::Pending);
        *ended.lock() = Some(fg_emitter.clone());
        // Wrap the parent's sink so tool/info events fan out to the
        // overlay's `ChildAgentActivity` stream in addition to the
        // normal forwarded path. The wrapper borrows `sink` for the
        // duration of this scope; the original `sink` reference is
        // shadowed below so every existing emit site downstream
        // routes through the wrapper without code changes.
        let fg_sink = crate::engine::sink::FgForwardingSink::new(
            sink,
            fg_emitter.clone(),
            parent_tool_call_id.map(str::to_string),
        );
        let sink: &dyn crate::engine::EngineSink = &fg_sink;
        // Now that the registry entry exists, transition to
        // `Running { iter: 0 }` so the overlay shows the agent as
        // active rather than queued. Its steps show as its tool calls'
        // activity; no per-step count is sent.
        fg_emitter.send(crate::child_agent::AgentStatus::Running { iter: 0 });
        // The terminal status goes out from `execute_sub_agent` once this
        // returns, by whichever of its exits; `_fg_guard`'s `Drop` removes
        // the registry entry.

        let setup = prepare(
            if is_fork {
                Persona::Fork
            } else {
                Persona::Named
            },
            agent_name,
            prompt,
            parent_config,
            mode,
            project_root,
            db,
            parent_thread_id,
            resume_thread,
            background,
            notes_vault.clone(),
            folder_access.clone(),
            sink,
            sub_agent_cache,
            parent_sandbox_policy,
            web_search_budget,
            network,
            parent_cache,
            mcp,
            &cancel,
        )
        .await?;
        let Prepared {
            sub_config,
            max_turns,
            sub_thread,
            memory_context,
            provider,
            workspace,
            effective_root,
            tools,
            tool_defs,
            deferred_tools,
            system_prompt,
        } = match setup {
            Setup::Ready(prepared) => *prepared,
            Setup::Failed(marker) => return Ok(marker),
        };
        // A background run's own trust is the clamped one; its calls run in
        // it, or in the thread's mode when that is stricter.
        if let Some(background) = background {
            background.mode.set_own(sub_config.trust);
            background.changes.notify();
        }
        // A blocking run's mailbox and stop, held for a client from before
        // its thread is announced, so one that answers the announcement
        // at once finds them (a background run's are its table entry's).
        let mut blocking_inbox = None;
        let _held = background.is_none().then(|| {
            let (inbox, rx) = tokio::sync::mpsc::channel(crate::tools::bg_agents::INBOX_SIZE);
            blocking_inbox = Some(rx);
            agents.hold_blocking(&sub_thread, inbox, cancel.clone())
        });
        // From here the run is a turn of its own thread, which its
        // clients see under that thread's id, as Codex's child threads.
        sink.emit(EngineEvent::SubAgentThread {
            thread_id: sub_thread.clone(),
            agent_name: agent_name.to_string(),
            prompt: prompt.to_string(),
            call_id: parent_tool_call_id.map(str::to_string),
            context_window: sub_config.max_context_tokens,
        });
        *thread_started.lock() = true;
        let effective_root_ref = effective_root.as_path();
        // What this run uses, stored in the sub-agent's own thread, as a
        // Codex sub-agent's thread records its own context: its model,
        // provider and tools can differ from the parent's, and its trust
        // is the clamped one. Under the parent's `InvokeAgent` call.
        let context_turn_id = parent_tool_call_id
            .map(str::to_string)
            .unwrap_or_else(|| format!("sub-agent-{my_invocation_id}"));
        crate::turn_context::context_item(
            &context_turn_id,
            &sub_config,
            sub_config.trust,
            effective_root_ref,
            &tool_defs,
            Some(&system_prompt),
            Some(memory_context.as_deref().unwrap_or_default()),
        )
        .store(db, &sub_thread)
        .await;

        // #1232 §3a: pre-flight context-budget check.
        //
        // Estimate `system_prompt + tool_defs + user_prompt` size against
        // the resolved `max_context_tokens` for this sub-agent. Bail with
        // an actionable breakdown when over budget instead of letting the
        // user see a raw `400 "Context size has been exceeded"` from
        // upstream (the actual UX in the bug-review thread that opened
        // #1232: 4/10 sub-agents failed this way with no usable hint).
        //
        // The estimate is heuristic and conservative — it doesn't account
        // for the response budget or any future tool-call traffic, but it
        // catches the common "baseline already exceeds the window"
        // failure mode that drove the issue. The main loop's compaction
        // handles the grow-during-the-conversation case.
        let first_message = match &memory_context {
            Some(memory) => format!("{memory}\n\n{prompt}"),
            None => prompt.to_string(),
        };
        let preflight = crate::inference_helpers::estimate_subagent_preflight(
            &system_prompt,
            &tool_defs,
            &first_message,
            sub_config.max_context_tokens,
        );
        tracing::debug!(
            agent = agent_name,
            preflight = %preflight.summary(),
            "sub-agent context pre-flight"
        );
        if preflight.is_over_budget() {
            // Surface to the inference loop's normal narrative so the
            // master TUI / headless clients all see the same
            // structured signal alongside the bubbled error.
            sink.emit(EngineEvent::Info {
                message: format!(
                    "  \u{1f6d1} {agent_name}: context pre-flight failed ({})",
                    preflight.summary()
                ),
            });
            // Best-effort cleanup mirrors the cancel path below — release
            // any provisioned workspace before bubbling so we don't leak
            // a tempdir on every over-budget sub-agent invocation.
            release_workspace(
                workspace.as_ref(),
                &sub_thread,
                &effective_root,
                agent_name,
                sink,
            )
            .await;
            anyhow::bail!(
                "Sub-agent '{agent_name}' context exceeds model window: {summary}. \
                 Reduce the prompt, drop tools (set `disallowed_tools` on the agent), \
                 or pick a model with a larger context window.",
                summary = preflight.summary(),
            );
        }

        // A sub-agent runs the main loop, as a Codex child runs `run_turn`:
        // provider retries, thinking replayed through the streaming call,
        // the loop guard, parallel tools, compaction and result truncation
        // come with it.
        {
            let mut sub_config = sub_config;
            sub_config.max_iterations = max_turns;
            if let Some(approver) = approver.clone() {
                tools.set_approver(approver);
            }
            tools.set_asking_agent(crate::approval_flow::AskingAgent {
                name: agent_name.to_string(),
                id: background.map(|b| b.id.clone()),
                thread_id: Some(sub_thread.clone()),
                waiting: background.map(|b| b.waiting.clone()),
            });
            let quiet = crate::engine::sink::SubAgentSink::new(sink);
            // A background agent's command channel carries `SendMessage`'s
            // messages, read as steering text between model calls; a
            // blocking one's carries what a client sends to its thread
            // (`turn/steer`), until it ends.
            let mut cmd_rx = match background.and_then(|b| b.mailbox.lock().take()) {
                Some(rx) => rx,
                None => blocking_inbox
                    .take()
                    .unwrap_or_else(|| tokio::sync::mpsc::channel(1).1),
            };
            let attached = background.and_then(|b| b.attached.clone());
            let mut steers: Vec<_> = attached.iter().cloned().collect();
            let git = crate::git::GitSnapshot::new(sub_config.commit_attribution);
            // Boxed: the loop's state is large, and this one runs inside the
            // parent's own loop, on the same task's stack.
            let outcome = Box::pin(crate::inference::inference_loop_outcome(
                crate::inference::InferenceContext {
                    project_root: effective_root_ref,
                    config: &sub_config,
                    db,
                    thread_id: &sub_thread,
                    system_prompt: &system_prompt,
                    memory_context: memory_context.as_deref(),
                    context_notes: None,
                    git_snapshot: &git,
                    provider: provider.as_ref(),
                    tools: &tools,
                    tool_defs: &tool_defs,
                    deferred_tools: &deferred_tools,
                    prompt_parts: None,
                    pending_images: None,
                    // In its own trust, clamped to the parent's mode above
                    // (`prepare`), as a Codex child's turns run under the
                    // approval and sandbox policy of its own config: a
                    // `"trust": "plan"` agent called from an Auto thread
                    // is asked and sandboxed as in Plan, as its registry and
                    // composed policy were built. The parent's mode can't
                    // change under a blocking run (a thread takes a new
                    // mode once its turn has ended).
                    mode: sub_config.trust,
                    // A background run outlives the turn that started it,
                    // so its thread's mode can change under it: each call
                    // runs in the stricter of its own trust and the
                    // thread's mode then, as Claude Code's teammates run in
                    // the lead's current mode. Codex's child keeps the mode
                    // it was spawned with; Koda departs from it here so that
                    // switching the thread to Plan stops background writes
                    // too. A switch back never widens it past `mode`.
                    follows: background.map(|b| b.mode.clone()),
                    sink: &quiet,
                    cancel: cancel.clone(),
                    cmd_rx: &mut cmd_rx,
                    queued_steers: &mut steers,
                    sent_folder_instructions: &Default::default(),
                    thread_allows,
                    bg_agents,
                    sub_agent_cache,
                    output_schema: None,
                    caller_spawner: Some(my_invocation_id),
                    suggestion: None,
                },
            ))
            .await;
            // What came after its last step stays for the table, which
            // starts a new run on it ([`crate::tools::bg_agents::BgAgents::finish`]).
            // Not what it ran on, whose text was its prompt: a run stopped before
            // its first step would start another on it, for ever.
            if let Some(background) = background {
                if attached.is_some() && steers.first() == attached.as_ref() {
                    steers.remove(0);
                }
                background.unread.lock().append(&mut steers);
                *background.mailbox.lock() = Some(cmd_rx);
            }
            let hint = release_workspace(
                workspace.as_ref(),
                &sub_thread,
                &effective_root,
                agent_name,
                sink,
            )
            .await;
            // The caller hears where the work is however the run ended: it
            // would start over.
            use crate::inference::TurnOutcome;
            match outcome {
                Err(e) if hint.is_none() => Err(e),
                Err(e) => Err(anyhow::anyhow!(with_workspace_hint(format!("{e:#}"), hint))),
                Ok(outcome)
                    if cancel.is_cancelled() || matches!(outcome, TurnOutcome::Abandoned) =>
                {
                    Ok(with_workspace_hint(CANCELLED_BY_PARENT.to_string(), hint))
                }
                Ok(
                    TurnOutcome::Aborted(message)
                    | TurnOutcome::BudgetSpent(message)
                    | TurnOutcome::Declined { message, .. },
                ) => Err(anyhow::anyhow!(with_workspace_hint(message, hint))),
                Ok(outcome) => {
                    let stopped = match outcome {
                        TurnOutcome::Finished { stopped } => stopped,
                        _ => None,
                    };
                    let history = db.load_context(&sub_thread).await?;
                    let limit = sub_config.max_iterations;
                    let answer = final_answer(&history, prompt, agent_name, limit, stopped);
                    let result = with_workspace_hint(answer, hint);
                    sub_agent_cache.put(agent_name, prompt, &result);
                    Ok(result)
                }
            }
        }
    }
}

/// What a review's reviewer takes from the thread it reviews for
/// ([`crate::thread::KodaThread::review_as`]).
pub(crate) struct ReviewParent<'a> {
    pub project_root: &'a std::path::Path,
    pub db: &'a koda_state::db::Database,
    pub thread_id: &'a str,
    /// The review's turn.
    pub turn_id: &'a str,
    /// The thread's tools: their sandbox policy, proxies, `WebSearch`
    /// budget, read cache and MCP servers, as a sub-agent takes its
    /// caller's.
    pub tools: &'a ToolRegistry,
    pub notes_vault: Option<std::path::PathBuf>,
    pub bg_agents: &'a std::sync::Arc<crate::child_agent::ChildAgentRegistry>,
    pub sub_agent_cache: &'a crate::sub_agent_cache::SubAgentCache,
    pub thread_allows: &'a crate::trust::ThreadAllows,
    pub cancel: CancellationToken,
}

/// Run a review's reviewer on the main loop, as a sub-agent runs, the way
/// Codex runs its review sub-conversation (`start_review_conversation`):
/// `config` ([`crate::review::reviewer_config`]) used as it is, `prompt`
/// as its request, Plan trust and no approver, so nothing asks; its events
/// go to `sink` ([`crate::review::ReviewerSink`]). Not cached: the code
/// under review changes outside Koda too. Returns how its loop ended and
/// its last answer.
pub(crate) async fn run_reviewer(
    parent: ReviewParent<'_>,
    config: crate::config::KodaConfig,
    prompt: &str,
    sink: &dyn crate::engine::EngineSink,
) -> Result<(crate::inference::TurnOutcome, Option<String>)> {
    let ReviewParent {
        project_root,
        db,
        thread_id,
        turn_id,
        tools: parent_tools,
        notes_vault,
        bg_agents,
        sub_agent_cache,
        thread_allows,
        cancel,
    } = parent;
    let name = crate::review::REVIEWER;
    // Whose usage its model calls are, as a sub-agent's.
    sink.emit(EngineEvent::SubAgentStart {
        agent_name: name.to_string(),
    });
    let policy = parent_tools.sandbox_policy().clone();
    let setup = prepare(
        Persona::Given(Box::new(config.clone())),
        name,
        prompt,
        &config,
        TrustMode::Plan,
        project_root,
        db,
        thread_id,
        None,
        None,
        notes_vault,
        parent_tools.folder_access_for_agent(),
        sink,
        sub_agent_cache,
        &policy,
        parent_tools.web_search_budget(),
        Inherited::of(parent_tools),
        Some(parent_tools.file_read_cache()),
        parent_tools.mcp_manager(),
        &cancel,
    )
    .await?;
    let prepared = match setup {
        Setup::Ready(prepared) => *prepared,
        // Only a worktree fails to set up, and the reviewer has none. Stopped as
        // it is set up, the review ends as cancelled, whatever this says.
        Setup::Failed(marker) => anyhow::bail!("{marker}"),
    };
    announce_reviewer(db, turn_id, name, &prepared).await;
    let quiet = crate::engine::sink::SubAgentSink::new(sink);
    let mut cmd_rx = tokio::sync::mpsc::channel(1).1;
    let mut steers = Vec::new();
    let git = crate::git::GitSnapshot::new(prepared.sub_config.commit_attribution);
    let outcome = Box::pin(crate::inference::inference_loop_outcome(
        crate::inference::InferenceContext {
            project_root: &prepared.effective_root,
            config: &prepared.sub_config,
            db,
            thread_id: &prepared.sub_thread,
            system_prompt: &prepared.system_prompt,
            memory_context: prepared.memory_context.as_deref(),
            context_notes: None,
            git_snapshot: &git,
            provider: prepared.provider.as_ref(),
            tools: &prepared.tools,
            tool_defs: &prepared.tool_defs,
            deferred_tools: &prepared.deferred_tools,
            prompt_parts: None,
            pending_images: None,
            mode: TrustMode::Plan,
            follows: None,
            sink: &quiet,
            cancel,
            cmd_rx: &mut cmd_rx,
            queued_steers: &mut steers,
            sent_folder_instructions: &Default::default(),
            thread_allows,
            bg_agents,
            sub_agent_cache,
            output_schema: None,
            caller_spawner: Some(next_invocation_id()),
            suggestion: None,
        },
    ))
    .await;
    release_workspace(
        prepared.workspace.as_ref(),
        &prepared.sub_thread,
        &prepared.effective_root,
        name,
        sink,
    )
    .await;
    let outcome = outcome?;
    let history = db.load_context(&prepared.sub_thread).await?;
    Ok((outcome, review_answer(&history)))
}

/// The reviewer's thread told what it runs with, and its tools told who
/// asks.
async fn announce_reviewer(
    db: &koda_state::db::Database,
    turn_id: &str,
    name: &str,
    prepared: &Prepared,
) {
    crate::turn_context::context_item(
        turn_id,
        &prepared.sub_config,
        prepared.sub_config.trust,
        &prepared.effective_root,
        &prepared.tool_defs,
        Some(&prepared.system_prompt),
        Some(prepared.memory_context.as_deref().unwrap_or_default()),
    )
    .store(db, &prepared.sub_thread)
    .await;
    // Named as a sub-agent so its loop runs as one: it can't start agents
    // and stops at its step limit. No approver: a call that would ask is
    // declined, which is Codex's `Never`.
    prepared
        .tools
        .set_asking_agent(crate::approval_flow::AskingAgent {
            name: name.to_string(),
            id: None,
            thread_id: Some(prepared.sub_thread.clone()),
            waiting: None,
        });
}

/// The reviewer's review: its last reply, when that reply called no tool
/// and has text. Codex takes the review only from the message that ended
/// the reviewer's turn (`last_agent_message`); a run stopped before one (the
/// loop guard, the step limit) gave none, and the line it wrote beside its
/// last tool call is a note on the way, not a review.
fn review_answer(history: &[koda_state::db::Message]) -> Option<String> {
    let last = history.iter().rev().find(|m| m.role == Role::Assistant)?;
    if last.tool_calls.is_some() {
        return None;
    }
    last.content
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// Give back a sub-agent's workspace and say what became of any work in it.
/// Returns the same words for the parent model, which has to know too.
async fn release_workspace(
    workspace: &(dyn WorkspaceProvider + Send + Sync),
    slot_id: &str,
    path: &std::path::Path,
    agent_name: &str,
    sink: &dyn crate::engine::EngineSink,
) -> Option<String> {
    match workspace.release(slot_id, path).await {
        Ok(Some(hint)) => {
            sink.emit(EngineEvent::Info {
                message: format!("  \u{1f335} {agent_name}: {hint}"),
            });
            Some(hint)
        }
        Ok(None) => None,
        Err(e) => {
            tracing::warn!("Workspace release failed for '{agent_name}': {e}");
            None
        }
    }
}

/// What a sub-agent in a worktree has to know. Git keeps a worktree's index and
/// refs under the main repo's `.git`, outside the sandbox's write root, and that's
/// deliberate: a sub-agent that could write refs could move `main` in Safe.
const WORKTREE_NOTE: &str = "You are working in a git worktree of your own. Koda commits \
     what you leave here to a branch when you finish, so don't run `git add` or `git commit`: \
     the sandbox blocks them.";

/// An agent's instructions, plus what its workspace changes about them.
fn instructions_for(instructions: &str, in_worktree: bool) -> String {
    if in_worktree {
        format!("{instructions}\n\n{WORKTREE_NOTE}")
    } else {
        instructions.to_string()
    }
}

/// Whether a sub-agent gets a git worktree rather than the project itself: when
/// its agent asks for one (`isolation: worktree`), as in Claude Code, whatever
/// its tools, since Bash can write too. `trust` is the sub-agent's own, and in
/// Plan it can't change anything. Safe no longer moves writers to a worktree:
/// they ask for their changes, as the main agent does.
fn needs_worktree(trust: TrustMode, isolation: AgentIsolation) -> bool {
    trust != TrustMode::Plan && isolation == AgentIsolation::Worktree
}

/// A sub-agent's answer, with where its work went if that isn't the project.
fn with_workspace_hint(result: String, hint: Option<String>) -> String {
    match hint {
        Some(hint) => format!("{result}\n\n{hint}"),
        None => result,
    }
}

/// isolated sub-agent's workspace provider can't provision.
///
/// Replaces the pre-fix silent fallback to `project_root` — which
/// dropped the sub-agent into the parent's unisolated working
/// tree and let parallel sub-agents race on the same files.
///
/// Same `[ERROR:` prefix convention as other structural-failure
/// markers so the model treats it as failure metadata rather
/// than a sub-agent answer. Includes the failure reason so the
/// parent can adapt (e.g. switch to a read-only sub-agent if
/// the underlying issue is no git repo).
fn workspace_provision_failure_marker(agent_name: &str, reason: &str) -> String {
    format!(
        "[ERROR: sub-agent '{agent_name}' could not provision an isolated workspace and was not \
         dispatched, to avoid corrupting the parent project tree (reason: {reason}). Either \
         resolve the workspace setup issue, retry without write tools, or attempt the work \
         directly without delegating.]"
    )
}

/// What a sub-agent run on `prompt` on the main loop returns: its last answer,
/// marked partial when the loop stopped at its step limit, as Claude Code returns a
/// sub-agent cut off at its `maxTurns`. Stopped by anything else before it
/// answered (the loop guard), it has no answer: the text it last wrote went
/// with a tool call, a note on the way, and Codex returns only a reply that
/// ended the turn (`last_agent_message`), nothing for one that didn't. The same
/// holds for a run that ended by itself without a word. An agent that was
/// continued has the answers of its earlier runs in its history, which aren't
/// this one's.
/// `stopped` is what the loop reports; it isn't worked out from the history,
/// which compaction shortens.
fn final_answer(
    history: &[koda_state::db::Message],
    prompt: &str,
    agent_name: &str,
    limit: u32,
    stopped: Option<&str>,
) -> String {
    // Compaction may have taken the prompt away, and all before it.
    let from = history
        .iter()
        .rposition(|m| m.role == Role::User && m.content.as_deref() == Some(prompt))
        .unwrap_or(0);
    let assistant = || {
        history[from..]
            .iter()
            .rev()
            .filter(|m| m.role == Role::Assistant)
    };
    let text_of = |m: &koda_state::db::Message| {
        m.content
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
    };
    // Its last reply called no tool: the model was done.
    let last = assistant().next().filter(|m| m.tool_calls.is_none());
    let answered = last.is_some();
    let text = match stopped {
        // Cut off: what it wrote on the way is all there is.
        Some("iteration_cap") => assistant().find_map(text_of),
        _ => last.and_then(text_of),
    };
    let partial = format!(
        "[partial: sub-agent '{agent_name}' stopped at its limit of {limit} steps before it \
         finished]"
    );
    match (stopped, text) {
        (Some("iteration_cap"), Some(text)) => format!("{text}\n\n{partial}"),
        (Some("iteration_cap"), None) => partial,
        (Some(reason), _) if !answered => {
            let by = match reason {
                "loop_guard" => "the loop guard (it kept repeating itself)",
                "max_tokens" => "its reply limit (max_tokens)",
                other => other,
            };
            format!(
                "[sub-agent '{agent_name}' was stopped by {by} before it gave an answer. Try \
                 a narrower prompt, do the work directly, or switch models.]"
            )
        }
        (_, Some(text)) => text,
        (_, None) => format!(
            "[sub-agent '{agent_name}' finished without producing any text response. Try \
             rephrasing the prompt, simplifying the task, or switching models.]"
        ),
    }
}

/// `InvokeAgent { run_in_background: true }`: start the sub-agent and
/// return its id at once, as Claude Code's `Agent` does in the background.
/// It reports through a notice when it finishes
/// ([`crate::tools::bg_agents::notice_text`]).
pub(crate) fn start_background(tx: &ToolExecutionContext<'_>, arguments: &str) -> Result<String> {
    let args: serde_json::Value = serde_json::from_str(arguments)?;
    let turn = tx.turn;
    let agent_name =
        parse_agent_name_required(&args, turn.project_root, turn.config.koda_home.as_deref())?;
    let prompt = args["prompt"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing 'prompt'"))?;
    if tx.caller_spawner.is_some() {
        anyhow::bail!("A sub-agent can't start sub-agents.");
    }
    if turn
        .sink
        .turn_budget()
        .is_some_and(|budget| budget.is_spent())
    {
        anyhow::bail!(
            "Budget limit reached: this turn has spent its token budget \
             (turn_token_budget), so no sub-agent can start. Finish with what you have."
        );
    }
    let agents = std::sync::Arc::clone(turn.tools.bg_registry.agents());
    let Some(run) = agents.start(&agent_name, prompt) else {
        anyhow::bail!(
            "{} background agents are already running, the most at once. Wait for one to \
             finish, or stop one with TaskStop.",
            crate::tools::bg_agents::MAX_RUNNING
        );
    };
    let id = run.id.clone();
    spawn_run(tx, &agents, run, arguments.to_string());
    Ok(format!(
        "Started agent {id} ({agent_name}) in the background. You'll be told when it \
         finishes: don't wait or poll for it, and don't do its work yourself. Go on with \
         other work, or end your turn if there is none. SendMessage to {id} gives it more \
         instructions; TaskStop with {id} stops it."
    ))
}

/// `SendMessage`: a running background agent reads `message` at its next
/// step; a finished one runs again with its whole conversation, in the
/// background, as Claude Code's `SendMessage` resumes an agent.
pub(crate) fn send_message(tx: &ToolExecutionContext<'_>, arguments: &str) -> Result<String> {
    use crate::tools::bg_agents::Delivery;
    let args: serde_json::Value = serde_json::from_str(arguments)?;
    let to = args["to"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("Missing 'to': the agent's id"))?;
    let message = args["message"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("Missing 'message'"))?;
    let agents = std::sync::Arc::clone(tx.turn.tools.bg_registry.agents());
    match agents.deliver(to, message) {
        Delivery::Queued => Ok(format!(
            "Sent. Agent {to} is running and reads your message at its next step, or right \
             after it finishes if it has taken its last."
        )),
        Delivery::Resume {
            agent_name, run, ..
        } => {
            let arguments = serde_json::json!({ "agent_name": agent_name, "prompt": message });
            spawn_run(tx, &agents, run, arguments.to_string());
            Ok(format!(
                "Agent {to} ({agent_name}) continues in the background with your message and \
                 its earlier conversation. You'll be told when it finishes."
            ))
        }
        Delivery::Backlog => anyhow::bail!(
            "Agent {to} didn't take the message: it holds {} it hasn't read yet. Wait for its \
             answer, then SendMessage again.",
            crate::tools::bg_agents::INBOX_SIZE
        ),
        Delivery::Unknown => anyhow::bail!(
            "No background agent {to}. SendMessage reaches agents started with \
             InvokeAgent{{run_in_background: true}}, by the id it returned."
        ),
        Delivery::Full => anyhow::bail!(
            "{} background agents are already running, the most at once; agent {to} can \
             continue once one finishes.",
            crate::tools::bg_agents::MAX_RUNNING
        ),
        Delivery::NoThread => anyhow::bail!(
            "Agent {to} ended before it began work, so there is nothing to continue. Start a \
             new agent instead."
        ),
    }
}

/// Start `run` of background agent `agent_name` on `message` outside any
/// tool call: an agent an earlier process of the thread ran until it
/// stopped, taken up in this one
/// ([`crate::thread::KodaThread::continue_background_agent`]). It runs
/// and reports as one `SendMessage` continues.
pub(crate) fn continue_run(
    tx: &ToolExecutionContext<'_>,
    agents: &std::sync::Arc<crate::tools::bg_agents::BgAgents>,
    run: crate::tools::bg_agents::Run,
    agent_name: &str,
    message: &str,
) {
    let arguments = serde_json::json!({ "agent_name": agent_name, "prompt": message });
    spawn_run(tx, agents, run, arguments.to_string());
}

/// A background agent's sink: its events reach the thread's sink as a
/// sub-agent's of `parent`, live, as a Codex child's notifications reach its
/// parent's clients: its steps as its own thread's turn, and its usage in
/// the thread's totals and breakdown by agent, as Claude Code counts a
/// background agent's. Its report arrives in the conversation as a notice.
struct ChildSink {
    thread: Option<std::sync::Arc<dyn crate::engine::EngineSink>>,
    parent: String,
}

impl crate::engine::EngineSink for ChildSink {
    fn emit(&self, event: EngineEvent) {
        if let Some(thread) = &self.thread {
            thread.emit_child(&self.parent, event);
        }
    }

    fn emit_child(&self, _parent: &str, event: EngineEvent) {
        self.emit(event);
    }

    /// It asks through the thread's approver, in the thread's client,
    /// so someone can answer where the thread has someone.
    fn can_ask(&self) -> bool {
        self.thread.as_ref().is_some_and(|thread| thread.can_ask())
    }
}

/// Run `run` of a background agent on its own task, with owned copies of
/// what the turn lends a blocking call. It sends nothing to the thread's
/// event stream, whose turns it outlives: its answer arrives as a notice.
/// A run that ends with messages it hadn't read goes on, on the same task,
/// with a new run on them.
fn spawn_run(
    tx: &ToolExecutionContext<'_>,
    agents: &std::sync::Arc<crate::tools::bg_agents::BgAgents>,
    run: crate::tools::bg_agents::Run,
    arguments: String,
) {
    let turn = tx.turn;
    let project_root = turn.project_root.to_path_buf();
    let config = turn.config.clone();
    let db = turn.db.clone();
    let thread_id = turn.thread_id.to_string();
    let bg_agents = std::sync::Arc::clone(turn.bg_agents);
    let mode = turn.mode;
    let web_search_budget = turn.tools.web_search_budget();
    let caller_spawner = tx.caller_spawner;
    let parent_cache = turn.tools.file_read_cache();
    // The parent's policy in the mode it runs in, which the agent's own is
    // composed over.
    let policy = turn.tools.policy_in(mode).into_owned();
    let table = std::sync::Arc::downgrade(agents);
    let approver = turn.tools.approver();
    let network = Inherited::of(turn.tools);
    let notes_vault = turn.tools.notes_vault();
    let folder_access = turn.tools.folder_access_for_agent();
    let mcp = turn.tools.mcp_manager();
    let thread_sink = turn.tools.thread_sink();
    // The thread's "allow for thread" set, shared.
    let allows = turn.thread_allows.clone();
    // Until its setup clamps it, the most it can have: the mode it starts,
    // or is continued, in. Each run of it on this task is clamped again
    // to that mode, never to a later, looser one.
    run.mode.set_own(mode);
    run.changes.notify();
    let first = run.clone();
    let task = async move {
        let mut run = run;
        let mut arguments = arguments;
        let mut attached = None;
        loop {
            let background = Background {
                id: run.id.clone(),
                mailbox: std::sync::Arc::clone(&run.mailbox),
                thread: std::sync::Arc::clone(&run.thread),
                waiting: run.waiting.clone(),
                unread: std::sync::Arc::clone(&run.unread),
                attached: attached.take(),
                mode: run.mode.clone(),
                changes: run.changes.clone(),
            };
            // Its steps go to its own thread's turn, which the thread's
            // clients hear of live; what it spends goes to the thread's
            // totals under its name too.
            let sink = ChildSink {
                thread: thread_sink.clone(),
                parent: format!("agent-{}", run.id),
            };
            // A background agent is never answered from the result cache:
            // continued or messaged, it isn't the same call twice.
            let cache = crate::sub_agent_cache::SubAgentCache::new();
            let Some(agents) = table.upgrade() else {
                return;
            };
            let parent = Parent {
                agents,
                project_root: &project_root,
                config: &config,
                db: &db,
                thread_id: &thread_id,
                sink: &sink,
                cancel: run.cancel.clone(),
                sub_agent_cache: &cache,
                bg_agents: &bg_agents,
                mode,
                thread_allows: &allows,
                web_search_budget: web_search_budget.clone(),
                caller_spawner,
                approver: approver.clone(),
                network: network.clone(),
                notes_vault: notes_vault.clone(),
                folder_access: folder_access.clone(),
                mcp: mcp.clone(),
            };
            let result = execute_sub_agent(
                parent,
                &arguments,
                Some(parent_cache.clone()),
                &policy,
                None,
                Some(&background),
            )
            .await;
            let Some(table) = table.upgrade() else {
                return;
            };
            let Some(next) = table.finish(&run, result) else {
                return;
            };
            arguments =
                serde_json::json!({ "agent_name": next.agent_name, "prompt": next.message })
                    .to_string();
            attached = next.attached;
            run = next.run;
        }
    };
    // Boxed: the sub-agent's future names this one's type through
    // `execute_one_tool`, as the blocking call's does.
    let task: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> = Box::pin(task);
    let handle = tokio::spawn(task);
    agents.attach(&first, tokio_util::task::AbortOnDropHandle::new(handle));
}

#[cfg(test)]
mod release_workspace_tests {
    use super::{
        WORKTREE_NOTE, instructions_for, needs_worktree, release_workspace, with_workspace_hint,
    };
    use crate::config::AgentIsolation;
    use crate::engine::EngineEvent;
    use crate::engine::sink::TestSink;
    use crate::trust::TrustMode;
    use koda_sandbox::WorkspaceProvider;
    use std::path::{Path, PathBuf};

    struct Saying(&'static str);

    #[async_trait::async_trait]
    impl WorkspaceProvider for Saying {
        async fn provision(&self, _slot_id: &str) -> anyhow::Result<PathBuf> {
            unimplemented!("only release runs here")
        }

        async fn release(&self, _slot_id: &str, _path: &Path) -> anyhow::Result<Option<String>> {
            match self.0 {
                "nothing" => Ok(None),
                "fails" => anyhow::bail!("no"),
                hint => Ok(Some(hint.to_string())),
            }
        }
    }

    async fn messages(provider: Saying) -> Vec<String> {
        let sink = TestSink::new();
        release_workspace(&provider, "slot", Path::new("/w"), "task", &sink).await;
        sink.events()
            .into_iter()
            .filter_map(|event| match event {
                EngineEvent::Info { message } => Some(message),
                _ => None,
            })
            .collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_hint_reaches_the_user() {
        let said = messages(Saying("still in /w")).await;
        assert_eq!(said.len(), 1);
        assert!(said[0].contains("task: still in /w"), "{said:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_hint_says_nothing() {
        assert!(messages(Saying("nothing")).await.is_empty());
        assert!(messages(Saying("fails")).await.is_empty());
    }

    #[test]
    fn only_a_worktree_adds_to_the_instructions() {
        assert_eq!(instructions_for("Do it.", false), "Do it.");
        let told = instructions_for("Do it.", true);
        assert!(told.starts_with("Do it."), "{told}");
        assert!(told.ends_with(WORKTREE_NOTE), "{told}");
    }

    #[test]
    fn a_hint_follows_the_answer() {
        let told = with_workspace_hint("Done.".into(), Some("On branch x".into()));
        assert_eq!(told, "Done.\n\nOn branch x");
        assert_eq!(with_workspace_hint("Done.".into(), None), "Done.");
    }

    #[test]
    fn only_an_agent_that_asks_gets_a_worktree() {
        use TrustMode::{Auto, Plan};
        assert!(!needs_worktree(Auto, AgentIsolation::None));
        assert!(needs_worktree(Auto, AgentIsolation::Worktree));
        assert!(!needs_worktree(Plan, AgentIsolation::Worktree));
    }
}

#[cfg(test)]
mod b21_tests {
    //! **#1022 B21** regression tests for the workspace-provision-
    //! failure marker.
    //!
    //! Pre-fix, an `Err` from `workspace.provision()` silently fell
    //! back to `project_root.to_path_buf()` — dropping the sub-agent
    //! into the parent's unisolated working tree and letting parallel
    //! sub-agents race on the same files. The marker is the
    //! short-circuit that replaces that fallback for write-tool sub-
    //! agents.
    //!
    //! These tests pin the *contract* of the marker (not its exact
    //! wording):
    //!
    //! - `[ERROR:` prefix so the model treats it as structural
    //!   failure metadata, not a sub-agent answer.
    //! - The agent name appears so multi-agent flows can identify
    //!   which sub-agent's workspace failed.
    //! - The failure reason is included so the parent / user can
    //!   diagnose (non-APFS volume, no git repo, etc.).
    //! - A re-strategize hint so the model doesn't just retry the
    //!   same prompt.
    //! - Single-line so it formats cleanly as a tool result.
    //!
    //! End-to-end coverage of the dispatch short-circuit itself
    //! requires injecting a `WorkspaceProvider` into the sub-agent
    //! dispatch path, which is not currently a public seam. Until
    //! that refactor lands, the marker contract here plus a manual
    //! check on a non-APFS macOS volume is the regression net.

    use super::workspace_provision_failure_marker;

    #[test]
    fn marker_has_error_prefix() {
        let m = workspace_provision_failure_marker("writer", "git worktree add failed");
        assert!(
            m.starts_with("[ERROR:"),
            "marker must start with `[ERROR:` so the model treats it as \
             structural failure, not a sub-agent answer; got: {m}"
        );
    }

    #[test]
    fn marker_includes_agent_name() {
        let m = workspace_provision_failure_marker("writer", "git worktree add failed");
        assert!(
            m.contains("'writer'"),
            "marker must name the sub-agent that failed so multi-agent \
             flows can disambiguate; got: {m}"
        );
    }

    #[test]
    fn marker_includes_failure_reason() {
        // The reason is the actionable bit — if it's missing, the
        // user has no way to know whether it's a misconfigured
        // volume, missing git repo, or something else. This
        // guarantees the underlying `e.to_string()` reaches the
        // parent agent intact.
        let m = workspace_provision_failure_marker("writer", "git worktree add failed");
        assert!(
            m.contains("git worktree add failed"),
            "marker must include the failure reason verbatim so it's \
             diagnosable; got: {m}"
        );
    }

    #[test]
    fn marker_does_not_silently_dispatch() {
        // The whole point of B21: the marker explicitly states the
        // sub-agent was *not* dispatched. If a future refactor
        // re-introduces the silent fallback and forgets this
        // wording, the model loses the signal that nothing ran.
        let m = workspace_provision_failure_marker("writer", "x");
        let lower = m.to_lowercase();
        assert!(
            lower.contains("not dispatched") || lower.contains("was not dispatched"),
            "marker must state the sub-agent was not dispatched, so the \
             parent doesn't assume the work happened; got: {m}"
        );
    }

    #[test]
    fn marker_includes_restrategize_hint() {
        // Without a hint, the model would tend to retry the same
        // prompt and hit the same provision failure. Same rationale
        // as the iteration-cap marker.
        let m = workspace_provision_failure_marker("writer", "x");
        let lower = m.to_lowercase();
        assert!(
            lower.contains("directly") || lower.contains("resolve") || lower.contains("retry"),
            "marker must hint at re-strategizing (e.g. resolve setup, \
             retry without write tools, do directly); got: {m}"
        );
    }

    #[test]
    fn marker_is_single_line() {
        let m = workspace_provision_failure_marker("writer", "git worktree add failed");
        assert!(
            !m.contains('\n'),
            "marker must be single-line for clean tool-result formatting; got:\n{m}"
        );
    }
}

#[cfg(test)]
mod parse_agent_name_required_tests {
    //! #1232 §5: schema declares `agent_name` required, and this
    //! module's runtime backstop holds the line for models that
    //! ignore the schema. The tests pin every branch so a future
    //! refactor that re-introduces an `unwrap_or("task")` fallback
    //! fails loudly here.

    use super::{available_agents_hint, parse_agent_name_required};
    use serde_json::json;
    use std::path::Path;

    /// Tests use `Path::new(".")` for the project root. Discovery
    /// will return only built-in agents (`explore`, `task`) plus any
    /// in `<cwd>/agents/` if it exists. The
    /// hint-suffix assertions only check for built-in names that
    /// must always be present.
    fn root() -> &'static Path {
        Path::new(".")
    }

    #[test]
    fn accepts_well_formed_string() {
        let name = parse_agent_name_required(&json!({"agent_name": "explore"}), root(), None)
            .expect("explore must parse");
        assert_eq!(name, "explore");
    }

    #[test]
    fn trims_surrounding_whitespace() {
        // Models occasionally emit `"  explore  "` from sloppy
        // template interpolation. Accept it rather than reject.
        let name = parse_agent_name_required(&json!({"agent_name": "  explore  "}), root(), None)
            .expect("trimmed string must parse");
        assert_eq!(name, "explore");
    }

    #[test]
    fn rejects_missing_field_with_actionable_hint() {
        let err = parse_agent_name_required(&json!({"prompt": "x"}), root(), None)
            .expect_err("missing agent_name must fail")
            .to_string();
        assert!(
            err.contains("'agent_name' is required"),
            "missing-field error must name the field: {err}"
        );
        assert!(
            err.contains("Available agent"),
            "error must list available agents: {err}"
        );
        // Built-ins must be discoverable from any project root.
        assert!(err.contains("task"), "hint must list `task`: {err}");
    }

    #[test]
    fn rejects_explicit_null() {
        let err = parse_agent_name_required(&json!({"agent_name": null}), root(), None)
            .expect_err("null agent_name must fail")
            .to_string();
        // null falls into the same arm as missing — same error message.
        assert!(err.contains("'agent_name' is required"), "got: {err}");
    }

    #[test]
    fn rejects_empty_string() {
        // Empty / whitespace-only strings are useless and silently-
        // routing them anywhere would resurrect the original bug.
        for empty in ["", "   ", "\t\n"] {
            let err = parse_agent_name_required(&json!({"agent_name": empty}), root(), None)
                .expect_err("empty agent_name must fail")
                .to_string();
            assert!(
                err.contains("non-empty"),
                "empty {empty:?} must produce 'non-empty' error: {err}"
            );
        }
    }

    #[test]
    fn rejects_wrong_types() {
        for (value, expected_kind) in [
            (json!({"agent_name": true}), "a boolean"),
            (json!({"agent_name": 42}), "a number"),
            (json!({"agent_name": ["explore"]}), "an array"),
            (json!({"agent_name": {"name": "explore"}}), "an object"),
        ] {
            let err = parse_agent_name_required(&value, root(), None)
                .expect_err("wrong-type agent_name must fail")
                .to_string();
            assert!(
                err.contains(expected_kind),
                "got: {err} — expected to mention {expected_kind:?}"
            );
            assert!(
                err.contains("Available"),
                "wrong-type error must also surface the available list: {err}"
            );
        }
    }

    #[test]
    fn hint_lists_builtins_and_fork() {
        let hint = available_agents_hint(root(), None);
        // The built-in agents must always be present.
        for name in ["explore", "task", "fork"] {
            assert!(hint.contains(name), "hint must list `{name}`: {hint}");
        }
        // Names are sorted + deduplicated; `fork` should appear exactly once
        // even though it's pushed in addition to discovery.
        let fork_count = hint.matches("fork").count();
        assert_eq!(fork_count, 1, "`fork` must not be duplicated: {hint}");
    }
}

#[cfg(test)]
mod error_chain_format_tests {
    //! #1232 §4: pin the contract that sub-agent dispatch error
    //! strings include the **entire** anyhow context chain, not just
    //! the topmost label.
    //!
    //! The bug-review thread that opened #1232 logged:
    //!   * msg #8–11: `Error invoking sub-agent: LLM API returned 400
    //!     Bad Request: {"error":"Context size has been exceeded."}`
    //!     — useful, the upstream HTTP body is a single `anyhow::bail!`
    //!     string so default `{e}` already shows everything.
    //!   * msg #19–20: `Error invoking sub-agent: Failed to call LLM
    //!     API` — useless, the underlying `reqwest::send()` cause
    //!     (network error, timeout, connection refused, ...) was added
    //!     by `.context("Failed to call LLM API")` in the provider but
    //!     `format!("{e}")` strips every layer except the top.
    //!
    //! Fix: switch every error-stringification site to `{e:#}` (anyhow's
    //! "alternate" Display flag) which walks the chain joined with ": ".
    //! These tests pin the format so a future "let's clean up the
    //! formatting" refactor can't silently regress to `{e}`.
    use anyhow::{Context, Error};
    #[test]
    fn alt_display_walks_chain_in_order_root_first_topmost_last() {
        // Build the exact shape `openai_compat.rs::chat` produces on
        // a network failure: an inner reqwest-style cause wrapped by
        // `.context("Failed to call LLM API")`.
        let e: Error = Err::<(), _>(anyhow::anyhow!("connection refused"))
            .context("error sending request for url")
            .context("Failed to call LLM API")
            .unwrap_err();
        // Default `{}` is the regression case the bug report flagged:
        // only the topmost label survives. Pin this so anyone reading
        // the test sees WHY we use `{:#}` everywhere.
        assert_eq!(format!("{e}"), "Failed to call LLM API");
        // `{:#}` walks the chain top-to-bottom, joined with ": ".
        // This is the contract every sub-agent error site relies on.
        assert_eq!(
            format!("{e:#}"),
            "Failed to call LLM API: error sending request for url: connection refused"
        );
    }
    #[test]
    fn fg_dispatch_error_string_format_contract() {
        // Mirror the literal `format!` in `tool_dispatch.rs`'s
        // foreground branch. If this assertion ever fails it means
        // someone reverted `{e:#}` → `{e}` and re-broke msg #19/20.
        let e: Error = Err::<(), _>(anyhow::anyhow!("timed out"))
            .context("Failed to call LLM API")
            .unwrap_err();
        let formatted = format!("Error invoking sub-agent: {e:#}");
        assert_eq!(
            formatted,
            "Error invoking sub-agent: Failed to call LLM API: timed out"
        );
    }
    #[test]
    fn bg_dispatch_error_string_format_contract() {
        // Mirror the literal `format!` in this module's bg-task branch
        // (the `Err(e) => tx.send(Err((format!("Error: {e:#}"), ...)))`
        // arm above). Same regression protection as the foreground test.
        let e: Error = Err::<(), _>(anyhow::anyhow!("dns lookup failed"))
            .context("error sending request for url")
            .context("Failed to call LLM API (stream)")
            .unwrap_err();
        let formatted = format!("Error: {e:#}");
        assert_eq!(
            formatted,
            "Error: Failed to call LLM API (stream): error sending request for url: dns lookup failed"
        );
    }
    #[test]
    fn single_layer_error_unchanged_by_alt_format() {
        // Negative regression: for the working sibling case (`anyhow::bail!`
        // already produces a rich message with no chain), `{:#}` and
        // `{}` must produce IDENTICAL output. This prevents a future
        // refactor that switches to `{:#}` from accidentally adding
        // a trailing colon or any other formatting noise to errors
        // that were already fine.
        let e: Error = anyhow::anyhow!(
            "LLM API returned 400 Bad Request: {{\"error\":\"Context size has been exceeded.\"}}"
        );
        assert_eq!(format!("{e}"), format!("{e:#}"));
    }
}

#[cfg(test)]
mod network_tests {
    use super::Inherited;
    use crate::tools::ToolRegistry;

    /// A sub-agent's commands go through the thread's proxies, and its
    /// network questions go where the parent's do: with no proxy its Bash
    /// had the network unfiltered. What one agent's search found, the others
    /// may open.
    #[test]
    fn a_sub_agent_uses_the_threads_proxies() {
        let dir = tempfile::tempdir().unwrap();
        let parent = ToolRegistry::new(dir.path().to_path_buf(), 100_000);
        parent.set_proxy_port(Some(4001));
        parent.set_socks5_port(Some(4002));
        let child =
            Inherited::of(&parent).attach(ToolRegistry::new(dir.path().to_path_buf(), 100_000));
        assert_eq!(child.proxy_port(), Some(4001));
        assert_eq!(child.socks5_port(), Some(4002));
        assert!(std::sync::Arc::ptr_eq(
            &child.network_approvals(),
            &parent.network_approvals()
        ));
        child.known_addresses().add_links(["https://example.com/a"]);
        assert!(parent.known_addresses().contains("https://example.com/a"));
    }

    /// A command that a sub-agent waits for can't hold up a thread nobody
    /// attends.
    #[test]
    fn a_sub_agents_background_commands_have_the_threads_time_limit() {
        let dir = tempfile::tempdir().unwrap();
        let parent = ToolRegistry::new(dir.path().to_path_buf(), 100_000);
        let limit = Some(std::time::Duration::from_secs(600));
        parent.bg_registry.set_time_limit(limit);
        let child =
            Inherited::of(&parent).attach(ToolRegistry::new(dir.path().to_path_buf(), 100_000));
        assert_eq!(child.bg_registry.time_limit(), limit);
    }
}

#[cfg(test)]
mod answer_tests {
    use super::{final_answer, review_answer};
    use koda_state::db::{Message, Role};

    fn message(role: Role, content: Option<&str>, tool_calls: Option<&str>) -> Message {
        Message {
            id: 0,
            thread_id: String::new(),
            role,
            content: content.map(String::from),
            full_content: None,
            tool_calls: tool_calls.map(String::from),
            tool_call_id: None,
            prompt_tokens: None,
            completion_tokens: None,
            cache_read_tokens: None,
            cache_creation_tokens: None,
            thinking_tokens: None,
            thinking_content: None,
            thinking_model: None,
            thinking_blocks: None,
            images: None,
            created_at: None,
        }
    }

    fn user(text: &str) -> Message {
        message(Role::User, Some(text), None)
    }

    fn said(text: &str) -> Message {
        message(Role::Assistant, Some(text), None)
    }

    /// An assistant message that called a tool, with a line beside the call.
    fn called(note: Option<&str>) -> Message {
        message(Role::Assistant, note, Some("[]"))
    }

    #[test]
    fn a_finished_run_returns_its_last_answer() {
        let history = [
            user("go"),
            called(Some("looking")),
            said("  done: 3 files  "),
        ];
        assert_eq!(
            final_answer(&history, "go", "explore", 30, None),
            "done: 3 files"
        );
    }

    #[test]
    fn a_run_cut_at_its_step_limit_returns_what_it_wrote_marked_partial() {
        let history = [user("go"), called(Some("found two so far"))];
        let answer = final_answer(&history, "go", "explore", 30, Some("iteration_cap"));
        assert!(answer.starts_with("found two so far\n\n[partial: sub-agent 'explore'"));
        assert!(answer.contains("limit of 30 steps"), "{answer}");

        let silent = [user("go"), called(None)];
        let answer = final_answer(&silent, "go", "explore", 30, Some("iteration_cap"));
        assert!(
            answer.starts_with("[partial: sub-agent 'explore'"),
            "{answer}"
        );
    }

    /// The line beside its last tool call is a note on the way, not an answer.
    #[test]
    fn a_run_stopped_before_it_answered_has_no_answer() {
        let history = [user("go"), called(Some("still looking"))];
        for (reason, by) in [
            ("loop_guard", "the loop guard"),
            ("max_tokens", "its reply limit"),
            ("budget", "stopped by budget"),
        ] {
            let answer = final_answer(&history, "go", "explore", 30, Some(reason));
            assert!(
                answer.starts_with("[sub-agent 'explore' was stopped by"),
                "{answer}"
            );
            assert!(answer.contains(by), "{answer}");
            assert!(!answer.contains("still looking"), "{answer}");
        }
    }

    #[test]
    fn a_stop_after_the_answer_keeps_the_answer() {
        let history = [user("go"), said("done")];
        assert_eq!(
            final_answer(&history, "go", "explore", 30, Some("loop_guard")),
            "done"
        );
    }

    #[test]
    fn a_run_that_wrote_nothing_says_so() {
        let history = [user("go"), called(None)];
        let answer = final_answer(&history, "go", "explore", 30, None);
        assert!(
            answer.contains("finished without producing any text"),
            "{answer}"
        );
    }

    /// Nor does a remark on the way, or the answer of an earlier run, pass for
    /// this one's.
    #[test]
    fn a_run_that_ends_without_a_word_says_so() {
        for history in [
            vec![user("go"), called(Some("Let me look at the file first."))],
            vec![
                user("go"),
                called(Some("looking")),
                message(Role::Assistant, None, None),
            ],
            vec![user("before"), said("the earlier answer"), user("go")],
            vec![
                user("go"),
                said("the answer to the same words"),
                user("go"),
                called(Some("looking")),
            ],
        ] {
            let answer = final_answer(&history, "go", "explore", 30, None);
            assert!(
                answer.contains("finished without producing any text"),
                "{answer}"
            );
        }
        let history = [
            user("before"),
            said("the earlier answer"),
            user("go"),
            called(None),
        ];
        let answer = final_answer(&history, "go", "explore", 30, Some("iteration_cap"));
        assert!(answer.starts_with("[partial: "), "{answer}");
    }

    #[test]
    fn the_review_is_the_reply_that_ended_the_turn() {
        let history = [
            user("review"),
            called(Some("reading")),
            said(" two findings "),
        ];
        assert_eq!(review_answer(&history).as_deref(), Some("two findings"));
    }

    #[test]
    fn a_reviewer_stopped_on_a_tool_call_gave_no_review() {
        assert_eq!(
            review_answer(&[user("review"), called(Some("reading"))]),
            None
        );
        assert_eq!(review_answer(&[user("review"), said("   ")]), None);
        assert_eq!(review_answer(&[user("review")]), None);
    }
}

#[cfg(test)]
mod resolve_config_tests {
    use super::{Persona, resolve_config};
    use crate::config::{AgentIsolation, KodaConfig, ProviderType};
    use crate::trust::TrustMode;

    fn parent() -> KodaConfig {
        let mut config = KodaConfig::default_for_testing(ProviderType::Anthropic);
        config.koda_home = None;
        config.max_iterations = 120;
        config
    }

    #[test]
    fn a_given_config_is_used_as_it_is() {
        let mut given = parent();
        given.agent_name = "reviewer".to_string();
        given.trust = TrustMode::Plan;
        given.max_iterations = 9;
        let dir = tempfile::tempdir().unwrap();
        let (config, max_turns, isolation) = resolve_config(
            Persona::Given(Box::new(given)),
            "reviewer",
            &parent(),
            TrustMode::Auto,
            dir.path(),
        )
        .unwrap();
        assert_eq!(config.agent_name, "reviewer");
        assert_eq!(config.trust, TrustMode::Plan);
        assert_eq!(max_turns, 9);
        assert_eq!(isolation, AgentIsolation::None);
    }

    /// The parent's config says the mode it started in; a fork runs in the
    /// mode the thread is in now.
    #[test]
    fn a_fork_takes_the_parents_config_at_its_runtime_mode() {
        let mut started_in_auto = parent();
        started_in_auto.trust = TrustMode::Auto;
        let dir = tempfile::tempdir().unwrap();
        let (config, max_turns, isolation) = resolve_config(
            Persona::Fork,
            "fork",
            &started_in_auto,
            TrustMode::Plan,
            dir.path(),
        )
        .unwrap();
        assert_eq!(config.trust, TrustMode::Plan);
        assert_eq!(config.model, started_in_auto.model);
        assert_eq!(max_turns, 120);
        assert_eq!(isolation, AgentIsolation::None);
    }

    /// `explore` declares Plan and no step limit of its own.
    #[test]
    fn a_named_agent_keeps_its_stricter_mode_and_the_parents_step_limit() {
        let dir = tempfile::tempdir().unwrap();
        let (config, max_turns, isolation) = resolve_config(
            Persona::Named,
            "explore",
            &parent(),
            TrustMode::Auto,
            dir.path(),
        )
        .unwrap();
        assert_eq!(config.agent_name, "explore");
        assert_eq!(config.trust, TrustMode::Plan);
        assert_eq!(max_turns, 120);
        assert_eq!(isolation, AgentIsolation::None);
    }

    #[test]
    fn an_agent_file_sets_its_step_limit_and_isolation_but_not_a_wider_mode() {
        let dir = tempfile::tempdir().unwrap();
        let agents = dir.path().join(crate::config::PROJECT_AGENTS_DIR);
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(
            agents.join("builder.json"),
            r#"{"name": "builder", "system_prompt": "Build it.", "trust": "auto",
                "max_iterations": 7, "isolation": "worktree"}"#,
        )
        .unwrap();
        let (config, max_turns, isolation) = resolve_config(
            Persona::Named,
            "builder",
            &parent(),
            TrustMode::Plan,
            dir.path(),
        )
        .unwrap();
        assert_eq!(config.trust, TrustMode::Plan);
        assert_eq!(max_turns, 7);
        assert_eq!(isolation, AgentIsolation::Worktree);
    }

    #[test]
    fn an_unknown_agent_is_an_error_that_names_it() {
        let dir = tempfile::tempdir().unwrap();
        let Err(error) = resolve_config(
            Persona::Named,
            "nobody",
            &parent(),
            TrustMode::Auto,
            dir.path(),
        ) else {
            panic!("an agent with no file and no built-in loaded");
        };
        assert!(
            format!("{error:#}").contains("Failed to load sub-agent: nobody"),
            "{error:#}"
        );
    }
}
