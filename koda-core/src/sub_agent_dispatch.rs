//! Sub-agent invocation and lifecycle management.
//!
//! Extracted from `tool_dispatch.rs` — handles `InvokeAgent` execution,
//! worktree provisioning, and sub-agent caching.
//! Each sub-agent gets its own session, provider, and (optionally) worktree
//! for isolation. Results are cached by `(agent_name, prompt_hash)`.

use crate::config::AgentIsolation;
use crate::engine::event::ToolOutcome;
use crate::engine::{ApprovalDecision, EngineEvent};
use crate::memory;
use crate::preview;
use crate::prompt::build_system_prompt;
use crate::providers::ChatMessage;
use crate::tool_dispatch::execute_one_tool;
use crate::tools::{self, ToolRegistry};
use crate::trust::{self, ToolApproval, TrustMode, derive_child_trust};
use crate::turn_context::ToolExecutionContext;
use koda_state::db::Role;
use koda_state::session_store::SessionStore;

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
/// Puppy session needs; we don't bother with wrap-around handling.
/// Starts at 1 so `0` can stay reserved for "unset" should the type
/// ever change.
static NEXT_INVOCATION_ID: AtomicU32 = AtomicU32::new(1);

/// Keeps the roles valid between a tool result and the grace-turn reminder.
/// Nothing was interrupted here, so `INTERRUPTED_TURN_SENTINEL` would tell the
/// model to carry on just before the reminder tells it to stop.
const GRACE_TURN_BRIDGE: &str = "[Turn budget reached.]";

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
/// etc. — see the bug-review session that opened the issue: 10/10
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
) -> anyhow::Result<String> {
    let raw = match args.get("agent_name") {
        Some(serde_json::Value::String(s)) => s,
        Some(serde_json::Value::Null) | None => {
            anyhow::bail!(
                "InvokeAgent: 'agent_name' is required \u{2014} no default. {hint}",
                hint = available_agents_hint(project_root),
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
                hint = available_agents_hint(project_root),
            );
        }
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        anyhow::bail!(
            "InvokeAgent: 'agent_name' must be a non-empty string. {hint}",
            hint = available_agents_hint(project_root),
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
fn available_agents_hint(project_root: &std::path::Path) -> String {
    let mut names: Vec<String> = crate::tools::agent::discover_all_agents(project_root)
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
    pub session_id: &'a str,
    pub sink: &'a dyn crate::engine::EngineSink,
    pub cancel: CancellationToken,
    pub sub_agent_cache: &'a crate::sub_agent_cache::SubAgentCache,
    pub bg_agents: &'a std::sync::Arc<crate::child_agent::ChildAgentRegistry>,
    pub mode: TrustMode,
    pub session_allows: &'a crate::trust::SessionAllows,
    /// Every agent in the session draws on one `WebSearch` budget, as in
    /// Claude Code.
    pub web_search_budget: std::sync::Arc<crate::tools::web_search::WebSearchBudget>,
    pub caller_spawner: Option<u32>,
    /// Where its approvals go: the session's client.
    pub approver: Option<std::sync::Arc<dyn crate::approval_flow::Approver>>,
    /// The session's proxies and what they ask, which a sub-agent's
    /// commands go through as the parent's do.
    pub network: Network,
    /// The session's notes vault: a sub-agent's edits there ask as the
    /// main agent's do.
    pub notes_vault: Option<std::path::PathBuf>,
    /// The session's MCP servers, which a sub-agent's tools include.
    pub mcp: Option<std::sync::Arc<tokio::sync::RwLock<crate::mcp::McpManager>>>,
}

/// The session's egress proxies and the questions they ask.
#[derive(Clone)]
pub(crate) struct Network {
    pub proxy_port: Option<u16>,
    pub socks5_port: Option<u16>,
    pub approvals: std::sync::Arc<crate::network_approval::NetworkApprovals>,
}

impl Network {
    pub(crate) fn of(tools: &ToolRegistry) -> Self {
        Self {
            proxy_port: tools.proxy_port(),
            socks5_port: tools.socks5_port(),
            approvals: tools.network_approvals(),
        }
    }

    /// Route `tools`' commands through these proxies.
    fn attach(self, tools: ToolRegistry) -> ToolRegistry {
        tools.set_proxy_port(self.proxy_port);
        tools.set_socks5_port(self.socks5_port);
        tools.with_network_approvals(self.approvals)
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
            session_id: turn.session_id,
            sink: turn.sink,
            cancel: turn.cancel.clone(),
            sub_agent_cache: turn.sub_agent_cache,
            bg_agents: turn.bg_agents,
            mode: turn.mode,
            session_allows: turn.session_allows,
            web_search_budget: turn.tools.web_search_budget(),
            caller_spawner: tx.caller_spawner,
            approver: turn.tools.approver(),
            network: Network::of(turn.tools),
            notes_vault: turn.tools.notes_vault(),
            mcp: turn.tools.mcp_manager(),
        }
    }
}

/// A background run's links to its entry in
/// [`crate::tools::bg_agents::BgAgents`].
pub(crate) struct Background {
    /// The agent's id, which its approval requests name.
    pub id: String,
    /// Messages from `SendMessage`, read at each step.
    pub inbox: crate::tools::bg_agents::Inbox,
    /// Set while it waits for an approval, for the background list.
    pub waiting: crate::tools::bg_agents::Waiting,
    /// The agent's session: filled to continue one, and filled by a new
    /// agent once its session exists.
    pub session: crate::tools::bg_agents::SessionSlot,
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
    let run = run_sub_agent(
        parent,
        arguments,
        parent_cache,
        parent_sandbox_policy,
        parent_tool_call_id,
        ended.clone(),
        background,
    );
    async move {
        let result = match run.await {
            // Stopped on its own, not with the caller's turn: say so, as
            // Codex reports the child's turn interrupted.
            Ok(output) if output == CANCELLED_BY_PARENT && !caller.is_cancelled() => {
                Ok(STOPPED.to_string())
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
        result
    }
}

/// What a sub-agent returns when it was stopped with the turn that called it.
const CANCELLED_BY_PARENT: &str = "[cancelled by parent]";

/// What it returns when it alone was stopped, at one of its approvals.
const STOPPED: &str =
    "[stopped: the user stopped this agent when it asked for approval; it did not finish]";

/// Where [`run_sub_agent`] leaves its status emitter once it registers.
type EndedSlot = std::sync::Arc<parking_lot::Mutex<Option<crate::child_agent::ChildStatusEmitter>>>;

/// How much of a sub-agent's output its final `ChildTaskUpdate` carries.
const ENDED_SUMMARY_CHARS: usize = 200;

/// What a sub-agent runs with: its config, its own session, provider,
/// workspace, tools and prompt. Built once per run by [`prepare`].
pub(crate) struct Prepared {
    pub sub_config: crate::config::KodaConfig,
    pub max_turns: u32,
    pub sub_session: String,
    pub memory_context: Option<String>,
    pub provider: Box<dyn crate::providers::LlmProvider + Send + Sync>,
    pub workspace: Box<dyn WorkspaceProvider + Send + Sync>,
    pub effective_root: std::path::PathBuf,
    pub tools: ToolRegistry,
    pub tool_defs: Vec<crate::providers::ToolDefinition>,
    pub system_prompt: String,
}

/// How a sub-agent's setup ended.
pub(crate) enum Setup {
    /// Ready to run.
    Ready(Box<Prepared>),
    /// It can't start: the marker the caller returns as the result.
    Failed(String),
}

/// Set up a sub-agent's run: its config (forked from the parent's or
/// loaded from its agent file, trust clamped to the parent's runtime mode),
/// its session (new, or a background agent's own to continue), its
/// workspace, its tool registry and tools, and its system prompt. One place,
/// so the run that uses it can move to the main loop.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn prepare(
    is_fork: bool,
    agent_name: &str,
    prompt: &str,
    parent_config: &crate::config::KodaConfig,
    mode: TrustMode,
    project_root: &std::path::Path,
    db: &koda_state::db::Database,
    parent_session_id: &str,
    resume_session: Option<String>,
    background: Option<&Background>,
    notes_vault: Option<std::path::PathBuf>,
    sink: &dyn crate::engine::EngineSink,
    sub_agent_cache: &crate::sub_agent_cache::SubAgentCache,
    parent_sandbox_policy: &koda_sandbox::SandboxPolicy,
    web_search_budget: std::sync::Arc<crate::tools::web_search::WebSearchBudget>,
    network: Network,
    parent_cache: Option<crate::tools::FileReadCache>,
    mcp: Option<std::sync::Arc<tokio::sync::RwLock<crate::mcp::McpManager>>>,
) -> Result<Setup> {
    // Fork inherits parent config; named agents load their own persona
    // but fall back to the parent's provider and model for anything not
    // explicitly set in the agent JSON.
    //
    // Inheritance rules (applied only when the agent JSON leaves a field None):
    //
    // provider + base_url — inherited from parent when the agent JSON sets
    //   neither. If the agent sets its own provider or base_url (e.g. a
    //   test-only "mock" agent or a specialist routed to a different endpoint)
    //   we respect that and leave it alone.
    //
    // model — inherited from parent only when (a) the agent JSON left it
    //   unset AND (b) we are also inheriting the provider. Cross-provider
    //   model names are not portable ("gemini-2.0-flash" means nothing on
    //   Anthropic), so if the agent has its own provider we leave the model
    //   resolved from that provider's defaults.
    // #1135: per-agent turn cap. Computed alongside `sub_config`
    // because for non-fork agents we need the **raw** JSON to
    // distinguish "explicit max_iterations" from "defaulted to 200
    // in `KodaConfig::for_agent_invocation`". A tuple return keeps
    // both values in scope without a redundant disk read.
    let (sub_config, max_turns, isolation) = if is_fork {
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
        let raw = crate::config::KodaConfig::load_agent_json(project_root, agent_name)
            .with_context(|| format!("Failed to load sub-agent: {agent_name}"))?;

        let mut cfg = crate::config::KodaConfig::load(project_root, agent_name)
            .with_context(|| format!("Failed to load sub-agent: {agent_name}"))?;

        let agent_has_own_provider = raw.provider.is_some() || raw.base_url.is_some();

        if !agent_has_own_provider {
            // Inherit parent's provider, base_url, and (if unset) model.
            // All three travel together: model names are provider-scoped.
            let model_override = raw.model.is_none().then(|| parent_config.model.clone());
            cfg = cfg.with_overrides(
                Some(parent_config.base_url.clone()),
                model_override,
                Some(parent_config.provider_type.to_string()),
            );
        }
        // else: agent opted into its own provider — use its resolved config
        // as-is. The agent JSON is responsible for any model it needs.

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

    let sub_session = if let Some(sid) = resume_session {
        sid
    } else {
        let sid = db
            .create_session_from(
                &sub_config.agent_name,
                project_root,
                &koda_state::session_store::SessionOrigin {
                    source: Some(koda_state::session_store::source::SUB_AGENT.to_string()),
                    parent_session_id: Some(parent_session_id.to_string()),
                    ..Default::default()
                },
            )
            .await?;
        db.set_metadata(
            &sid,
            koda_state::session_store::PARENT_SESSION_KEY,
            parent_session_id,
        )
        .await?;
        // From here the sub-agent's lines are its own session's.
        tracing::Span::current().record("session_id", sid.as_str());
        // Fork: copy parent conversation history into the new session.
        //
        // **#1022 B20**: was a per-row loop — N×(`insert_message`
        // + `mark_message_complete` for assistant rows), each
        // call its own fsync, on the synchronous fork hot path.
        // For a 200-message parent that's ~600 round-trips and
        // hundreds of ms of disk wait. Now a single transaction
        // via `copy_messages_into_session` (one fsync at COMMIT,
        // `completed_at` written inline for assistant rows).
        if is_fork {
            let parent_history = db.load_context(parent_session_id).await?;
            db.copy_messages_into_session(&sid, &parent_history).await?
        }
        if let Some(background) = background {
            *background.session.lock() = Some(sid.clone());
        }
        sid
    };

    db.insert_message(&sub_session, &Role::User, Some(prompt), None, None, None)
        .await?;

    // The same two blocks the main agent's request opens with, the
    // instruction files' and the notes', unless the agent skips memory.
    let memory_context = if sub_config.skip_memory {
        None
    } else {
        crate::prompt::memory_context_with_vault(
            &memory::load(project_root)?,
            notes_vault.as_deref(),
        )
    };

    let provider = crate::providers::create_provider(&sub_config.provider_settings());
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
        let worktrees_root = koda_config::config_dir()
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
    let effective_root = match workspace.provision(&sub_session).await {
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
            sub_agent_cache.put(agent_name, prompt, &marker);
            return Ok(Setup::Failed(marker));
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
    let effective_root_ref = effective_root.as_path();

    let tools = {
        let registry = ToolRegistry::with_trust(
            effective_root.clone(),
            sub_config.max_context_tokens,
            sub_config.trust,
        );
        // Phase 5 PR-4 of #934: compose the parent's effective policy
        // with the child's. Per-field rules in [`SandboxPolicy::compose`]
        // (denies union, allows parent-wins, limits min, trust strictest)
        // ensure the child can never widen the parent's surface — only
        // narrow it. PR-2 installed the child policy verbatim; PR-4
        // makes the install additive over the parent so chains of
        // sub-agents accumulate restrictions monotonically.
        let composed_policy = crate::sandbox::compose_child_policy(
            parent_sandbox_policy,
            sub_config.trust,
            effective_root_ref,
        );
        let registry = registry
            .with_sandbox_policy(composed_policy)
            .with_web_search_budget(web_search_budget);
        // Through the session's proxies, as the parent's commands go:
        // no unfiltered network, and an unlisted host asks in the main
        // session.
        let registry = network.attach(registry);
        let registry = match parent_cache {
            Some(cache) => registry.with_shared_cache(cache),
            None => registry,
        };
        // `WebSearch` on a Claude model searches with Anthropic's tool.
        registry.set_web_searcher(provider.web_searcher(&sub_config.model_settings.model));
        registry.set_page_reader(Some(std::sync::Arc::new(
            crate::tools::web_fetch::ModelPageReader::new(&sub_config),
        )));
        registry.set_notes_vault(notes_vault.clone());
        // The session's MCP servers, as Codex's and Claude Code's
        // sub-agents have them: their tools, with each server's
        // instructions in its tools' descriptions.
        if let Some(mcp) = mcp {
            registry.set_mcp_manager(mcp);
        }
        registry
    };
    let tool_defs = {
        let mut denied = sub_config.disallowed_tools.clone();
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
        // surface area. Codex matches this stance — their
        // sub-agents can't spawn sub-agents either. The master
        // agent at depth 0 can fire as many parallel/background
        // workers as it wants; workers complete their task and
        // report back. Flat by design.
        //
        // Filtering at the tool-def level keeps the model from
        // ever seeing the tool. The sub-agent dispatch loop also
        // contains a defense-in-depth refusal in case a rogue or
        // scripted model emits `InvokeAgent` or `SpawnAgent`
        // regardless.
        if !denied.contains(&"InvokeAgent".to_string()) {
            denied.push("InvokeAgent".to_string());
        }
        // #1325 Phase 5a: SpawnAgent re-maps to InvokeAgent at dispatch
        // time, so it must be denied here too. Without this a sub-agent
        // could call SpawnAgent → tool_dispatch re-maps → execute_sub_agent
        // → unbounded mutual recursion, silently bypassing the flat-design
        // invariant above. Deny both names so the model never sees either.
        if !denied.contains(&"SpawnAgent".to_string()) {
            denied.push("SpawnAgent".to_string());
        }
        // #1022 B8: AskUser requires a live `cmd_rx` connected to the
        // user. Sub-agents have a detached channel (foreground sub-agents
        // get `&mut mpsc::channel(1).1` from the parent dispatch path,
        // bg agents get an even more detached one). Filter the tool out
        // entirely so the model never tries to call it. Without this
        // filter the call falls through to the registry stub and the
        // sub-agent gets `"AskUser is handled by the inference loop."`
        // back as a tool result — which the model then dutifully
        // hallucinates around.
        if !denied.contains(&"AskUser".to_string()) {
            denied.push("AskUser".to_string());
        }
        // Background agents are the main agent's: a sub-agent has none
        // to message.
        if !denied.contains(&"SendMessage".to_string()) {
            denied.push("SendMessage".to_string());
        }
        // The next-step box is the turn's, drawn for the user: a
        // sub-agent's work ends in its report to the main agent.
        if !denied.contains(&"WrapUp".to_string()) {
            denied.push("WrapUp".to_string());
        }
        // A goal is the session's, kept by its main agent; a sub-agent
        // works on the task it was given.
        for name in crate::goal::GOAL_TOOL_NAMES {
            if !denied.iter().any(|d| d == name) {
                denied.push(name.to_string());
            }
        }
        // Other sessions are reached through the main agent, whose
        // registry the host gave the way to them; a sub-agent's has none.
        for name in ["SearchSessions", "ReadSession"] {
            if !denied.iter().any(|d| d == name) {
                denied.push(name.to_string());
            }
        }
        // Phase E of #996 wired `caller_spawner` through the
        // dispatch layer, so the bg-task tools (ListBackgroundTasks /
        // CancelTask / WaitTask) now correctly scope to the calling
        // sub-agent's own invocation id — a sub-agent only sees
        // bg work *it* spawned. The earlier blanket denylist that
        // hid these tools from sub-agents has been removed.
        tools.set_shell_search(sub_config.shell_search);
        let takes = sub_config.input_modalities();
        tools.set_takes_images(takes.contains(&koda_config::InputModality::Image));
        tools.set_takes_pdfs(takes.contains(&koda_config::InputModality::Pdf));
        let mut defs = tools.get_definitions(&sub_config.allowed_tools, &denied);
        if sub_config.shell_search {
            crate::shell_search::adapt_tool_defs(&mut defs);
        }
        defs
    };
    let env = crate::prompt::EnvironmentInfo {
        project_root: effective_root_ref,
        model: &sub_config.model,
        platform: std::env::consts::OS,
    };
    let mut system_prompt = build_system_prompt(
        &instructions_for(&sub_config.system_prompt, effective_root != project_root),
        &env,
        false, // no person answers a sub-agent
        // but its requests to leave the sandbox ask in the main session
        sink.can_ask(),
        &tools.skill_registry,
    );
    if sub_config.shell_search {
        system_prompt = crate::shell_search::adapt_prompt(&system_prompt);
    }
    Ok(Setup::Ready(Box::new(Prepared {
        sub_config,
        max_turns,
        sub_session,
        memory_context,
        provider,
        workspace,
        effective_root,
        tools,
        tool_defs,
        system_prompt,
    })))
}

#[tracing::instrument(skip_all, fields(agent_name, cached = false, session_id = tracing::field::Empty))]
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
    // sub-agent's events are persisted to `session_events` with this
    // id as `parent_tool_call_id`, so the transcript renderer folds
    // them under the parent's `InvokeAgent` tool result.
    parent_tool_call_id: Option<&'a str>,
    ended: EndedSlot,
    background: Option<&'a Background>,
) -> impl std::future::Future<Output = Result<String>> + Send + 'a {
    async move {
        // #1265 item 4 PR-3: rebind context fields to the same names
        // the body has used since pre-refactor, so the rest of this
        // 700-line function reads exactly as before. The parent's
        // `tools` registry is intentionally NOT bound — sub-agents
        // build their own from `sub_config.allowed_tools`.
        let Parent {
            project_root,
            config: parent_config,
            db,
            session_id: parent_session_id,
            sink,
            cancel,
            sub_agent_cache,
            bg_agents,
            mode,
            session_allows,
            web_search_budget,
            caller_spawner: parent_spawner,
            approver,
            network,
            notes_vault,
            mcp,
        } = parent;
        // A background agent being continued works in its own session again.
        let resume_session = background.and_then(|b| b.session.lock().clone());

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
        // ...). The bug-review session that opened the issue showed
        // 10/10 InvokeAgent calls hit this path.
        //
        // Validation is extracted into a free function so the
        // missing / wrong-type / empty / bad-name branches can be
        // unit-tested without spinning up the full dispatch
        // plumbing. The error message lists available agents so the
        // model can self-correct on the next turn.
        let agent_name_owned = parse_agent_name_required(&args, project_root)?;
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
        // active rather than queued; the loop below pushes
        // `Running { iter }` on every iteration.
        fg_emitter.send(crate::child_agent::AgentStatus::Running { iter: 0 });
        // The terminal status goes out from `execute_sub_agent` once this
        // returns, by whichever of its exits; `_fg_guard`'s `Drop` removes
        // the registry entry.

        let setup = prepare(
            is_fork,
            agent_name,
            prompt,
            parent_config,
            mode,
            project_root,
            db,
            parent_session_id,
            resume_session,
            background,
            notes_vault.clone(),
            sink,
            sub_agent_cache,
            parent_sandbox_policy,
            web_search_budget,
            network,
            parent_cache,
            mcp,
        )
        .await?;
        let Prepared {
            sub_config,
            max_turns,
            sub_session,
            memory_context,
            provider,
            workspace,
            effective_root,
            tools,
            tool_defs,
            system_prompt,
        } = match setup {
            Setup::Ready(prepared) => *prepared,
            Setup::Failed(marker) => return Ok(marker),
        };
        let effective_root_ref = effective_root.as_path();
        // What this run uses, stored in the sub-agent's own session, as a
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
        .store(db, &sub_session)
        .await;

        // #1265 item 4 PR-3: build the sub-agent's own dispatch
        // context once. Used by both `execute_one_tool` callsites in
        // the per-iteration loop below — PR-2 had to construct this
        // inline twice with identical args. Hoisted here because
        // `sub_config`, `sub_session`, and `tools` are all bound by
        // this point and don't change across iterations.
        let sub_turn = crate::turn_context::TurnContext::new(
            project_root,
            &sub_config,
            db,
            &sub_session,
            sink,
            cancel.clone(),
            sub_agent_cache,
            bg_agents,
            mode,
            &tools,
            session_allows,
        );
        let sub_tx =
            crate::turn_context::ToolExecutionContext::new(&sub_turn, Some(my_invocation_id));

        // #1135: gemini-pattern grace turn. When `iter > max_turns` we
        // append a user reminder to the message list ("you have one
        // final chance — give your best answer NOW, no more tools")
        // and run exactly one more turn. Whatever the model returns on
        // that turn is the final answer (tool calls in the grace
        // response are ignored, not dispatched). Tracked here rather
        // than via `iter`-arithmetic alone because the loop body must
        // know which iteration was "the grace one" to decide whether
        // to dispatch tools or short-circuit to a return.
        //
        // Mirrors gemini-cli's `executeFinalWarningTurn` in
        // `local-executor.ts:436`.
        let mut grace_turn_done = false;

        // #1232 §3a: pre-flight context-budget check.
        //
        // Estimate `system_prompt + tool_defs + user_prompt` size against
        // the resolved `max_context_tokens` for this sub-agent. Bail with
        // an actionable breakdown when over budget instead of letting the
        // user see a raw `400 "Context size has been exceeded"` from
        // upstream (the actual UX in the bug-review session that opened
        // #1232: 4/10 sub-agents failed this way with no usable hint).
        //
        // The estimate is heuristic and conservative — it doesn't account
        // for the response budget or any future tool-call traffic, but it
        // catches the common "baseline already exceeds the window"
        // failure mode that drove the issue. Subsequent in-loop estimates
        // (`estimate_tokens(&messages)` further down) handle the
        // grow-during-the-conversation case.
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
                &sub_session,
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

        // A blocking sub-agent runs the main loop, as a Codex child runs
        // `run_turn`: provider retries, thinking replayed through the
        // streaming call, the loop guard, parallel tools, compaction and
        // result truncation come with it.
        if background.is_none() {
            let mut sub_config = sub_config;
            sub_config.max_iterations = max_turns;
            if let Some(approver) = approver.clone() {
                tools.set_approver(approver);
            }
            tools.set_asking_agent(crate::approval_flow::AskingAgent {
                name: agent_name.to_string(),
                id: None,
                waiting: None,
            });
            let quiet = crate::engine::sink::SubAgentSink::new(sink);
            // Nobody answers a sub-agent's loop, so its channel is closed:
            // its step limit ends the run instead of asking to extend it.
            let (_, mut cmd_rx) = tokio::sync::mpsc::channel(1);
            let mut steers = Vec::new();
            let git = crate::git::GitSnapshot::new(sub_config.commit_attribution);
            // Boxed: the loop's state is large, and this one runs inside the
            // parent's own loop, on the same task's stack.
            let outcome = Box::pin(crate::inference::inference_loop_outcome(
                crate::inference::InferenceContext {
                    project_root: effective_root_ref,
                    config: &sub_config,
                    db,
                    session_id: &sub_session,
                    system_prompt: &system_prompt,
                    memory_context: memory_context.as_deref(),
                    git_snapshot: &git,
                    provider: provider.as_ref(),
                    tools: &tools,
                    tool_defs: &tool_defs,
                    deferred_tools: &[],
                    prompt_parts: None,
                    pending_images: None,
                    mode,
                    sink: &quiet,
                    cancel: cancel.clone(),
                    cmd_rx: &mut cmd_rx,
                    queued_steers: &mut steers,
                    session_allows,
                    bg_agents,
                    sub_agent_cache,
                    output_schema: None,
                    caller_spawner: Some(my_invocation_id),
                },
            ))
            .await;
            let hint = release_workspace(
                workspace.as_ref(),
                &sub_session,
                &effective_root,
                agent_name,
                sink,
            )
            .await;
            let outcome = outcome?;
            if cancel.is_cancelled() || matches!(outcome, crate::inference::TurnOutcome::Abandoned)
            {
                return Ok(CANCELLED_BY_PARENT.to_string());
            }
            if let crate::inference::TurnOutcome::Aborted(message)
            | crate::inference::TurnOutcome::BudgetSpent(message) = outcome
            {
                anyhow::bail!("{message}");
            }
            let history = db.load_context(&sub_session).await?;
            let result = with_workspace_hint(
                final_answer(&history, agent_name, sub_config.max_iterations),
                hint,
            );
            sub_agent_cache.put(agent_name, prompt, &result);
            return Ok(result);
        }

        // An async block so every `?` in the loop ends up below, where the
        // workspace goes back and any work left in it stays findable.
        let result: Result<String> = async {
            for iter in 1u32.. {
                // #1110: sub-agents have no hardcoded iteration cap. Termination
                // is driven by the model (clean stop, no tool calls), `LoopDetector`
                // (consecutive identical calls -> feedback -> hard stop), parent
                // cancellation, or context exhaustion. Per DESIGN.md P3:
                // "Let the model drive [...] don't scaffold around weakness."
                //
                // Push the live iteration counter so the TUI overlay and
                // headless clients reflect real progress instead of the
                // `iter: 0` placeholder sent on entry.
                fg_emitter.send(crate::child_agent::AgentStatus::Running { iter });
                // `SendMessage` to a running background agent: read at its
                // next step, as a steer is by the main agent.
                if let Some(background) = background {
                    let messages = std::mem::take(&mut *background.inbox.lock());
                    for message in messages {
                        db.insert_message(
                            &sub_session,
                            &Role::User,
                            Some(&message),
                            None,
                            None,
                            None,
                        )
                        .await?;
                    }
                }
                // Respect parent cancellation (#286)
                if cancel.is_cancelled() {
                    // Release workspace on cancellation.
                    release_workspace(
                        workspace.as_ref(),
                        &sub_session,
                        &effective_root,
                        agent_name,
                        sink,
                    )
                    .await;
                    return anyhow::Ok(CANCELLED_BY_PARENT.to_string());
                }
                let history = db.load_context(&sub_session).await?;
                let mut messages = crate::inference_helpers::assemble_messages(
                    &ChatMessage::text("system", &system_prompt),
                    &history,
                    &sub_config.model,
                );
                crate::inference_helpers::prepend_project_memory(
                    &mut messages,
                    memory_context.as_deref(),
                );
                crate::inference_helpers::fit_media(&mut messages, &sub_config.input_modalities());
                if !sub_config.tool_result_images() {
                    crate::inference_helpers::lift_tool_images(&mut messages);
                }

                sink.emit(EngineEvent::SpinnerStart {
                    message: format!("  \u{1f9a5} {agent_name} thinking..."),
                });

                // #1135: append the grace-turn reminder when this iteration
                // is the one that exceeded the cap. The reminder is stuffed
                // into the OUTGOING `messages` only — it is not persisted
                // to the DB, so a future replay won't see it twice. The
                // strict "text only, no tools" framing matches gemini's
                // wording (`local-executor.ts::getFinalWarningMessage`).
                //
                // It goes out as `user`: only the leading system prompt reaches
                // the model as `system`. Anthropic would drop a later one and
                // Gemini would let it replace the system prompt.
                if iter > max_turns && !grace_turn_done {
                    grace_turn_done = true;
                    let warning = format!(
                        "You have reached the maximum number of turns ({max_turns}) for this \
                         sub-agent invocation. You have ONE final chance to complete the task. \
                         You MUST respond with your best answer NOW as plain text. DO NOT call \
                         any more tools \u{2014} any tool calls in this response will be ignored. \
                         Summarize what you found, what you would do next if you had more turns, \
                         and explain that your investigation was interrupted by the budget."
                    );
                    crate::inference_helpers::repair_alternation(&mut messages, GRACE_TURN_BRIDGE);
                    messages.push(ChatMessage::text("user", &warning));
                    tracing::warn!(
                        agent = agent_name,
                        iter,
                        max_turns,
                        "sub-agent reached max_turns; running grace turn"
                    );
                    sink.emit(EngineEvent::Info {
                        message: format!(
                            "  \u{23f3} {agent_name}: reached max turns ({max_turns}); requesting final summary"
                        ),
                    });
                }

                // The turn's budget spent, the sub-agent makes no further
                // call and returns what it has, as Claude Code stops a
                // running sub-agent at `--max-budget-usd`.
                if sink.turn_budget().is_some_and(|budget| budget.is_spent()) {
                    sink.emit(EngineEvent::SpinnerStop);
                    release_workspace(
                        workspace.as_ref(),
                        &sub_session,
                        &effective_root,
                        agent_name,
                        sink,
                    )
                    .await;
                    let so_far = db
                        .last_assistant_message(&sub_session)
                        .await
                        .unwrap_or_default();
                    let note = "[stopped: the turn's token budget (turn_token_budget) is spent]";
                    return Ok(if so_far.trim().is_empty() {
                        note.to_string()
                    } else {
                        format!("{note}\n\n{so_far}")
                    });
                }
                let chat = provider.chat(&messages, &tool_defs, &sub_config.model_settings);
                let Some(response) = unless_cancelled(&cancel, chat).await else {
                    sink.emit(EngineEvent::SpinnerStop);
                    release_workspace(
                        workspace.as_ref(),
                        &sub_session,
                        &effective_root,
                        agent_name,
                        sink,
                    )
                    .await;
                    return Ok(CANCELLED_BY_PARENT.to_string());
                };
                let response = response?;
                sink.emit(EngineEvent::ModelUsage {
                    usage: crate::engine::UsageTotals::of_call(provider.as_ref(), &response.usage),
                });
                sink.emit(EngineEvent::SpinnerStop);

                let tool_calls_json = if response.tool_calls.is_empty() {
                    None
                } else {
                    Some(serde_json::to_string(&response.tool_calls)?)
                };

                // **koda#1101**: capture msg_id and mark the assistant
                // message complete. Pre-fix this call discarded the row
                // ID and never marked complete, so `load_context` (which
                // filters out `(role = 'assistant' AND completed_at IS
                // NULL)`) dropped every sub-agent assistant turn from
                // the next iteration's history. The orphan tool-result
                // rows then got pruned by `prune_mismatched_tool_calls`,
                // leaving the sub-agent with `[system, user]` only — it
                // re-issued the same tool call every iteration until the
                // cap. Mirrors the parent inference loop's pattern at
                // `inference.rs::mark_message_complete`. The contract is
                // pinned by `db::tests::load_context_excludes_incomplete_assistant_messages`.
                let assistant_msg_id = db
                    .insert_message(
                        &sub_session,
                        &Role::Assistant,
                        response.content.as_deref(),
                        tool_calls_json.as_deref(),
                        None,
                        Some(&crate::inference_helpers::stored_usage(&response.usage)),
                    )
                    .await?;
                db.mark_message_complete(assistant_msg_id).await?;
                if let Some(reasoning) = response.reasoning.as_deref() {
                    db.update_message_thinking_content(
                        assistant_msg_id,
                        &sub_config.model,
                        reasoning,
                    )
                        .await?;
                }

                // #1135: if this iteration was the grace turn, return
                // immediately regardless of whether the model called tools.
                // The grace contract is exactly one extra LLM call —
                // dispatching its tool calls would defeat the budget.
                // Falls through to the normal empty-tool-calls return path
                // when the model complied (typical case after the strong
                // "text only" framing); short-circuits with a marker if the
                // model defied the instruction and tried to keep tooling.
                if grace_turn_done {
                    let result = match response.content.as_deref() {
                        Some(text) if !text.trim().is_empty() => text.to_string(),
                        _ => format!(
                            "[max_turns reached: agent exceeded the {max_turns}-turn budget \
                             and did not produce a final summary on its grace turn. \
                             {n} pending tool call(s) were dropped.]",
                            n = response.tool_calls.len(),
                        ),
                    };
                    let hint = release_workspace(
                        workspace.as_ref(),
                        &sub_session,
                        &effective_root,
                        agent_name,
                        sink,
                    )
                    .await;
                    let result = with_workspace_hint(result, hint);
                    sub_agent_cache.put(agent_name, prompt, &result);
                    return Ok(result);
                }

                if response.tool_calls.is_empty() {
                    // **#1369**: pre-fix this branch did
                    //     `response.content.unwrap_or_else(|| "(no output)".to_string())`
                    // and returned. That worked when the model produced a
                    // final summary, but a sub-agent loop can also exit
                    // here with `content == None` (or `Some("")`) when the
                    // model emits a bare stop signal after a long tool
                    // chain — a documented Gemini behavior, and reachable
                    // from any provider per `providers/{anthropic,gemini,
                    // openai_compat}.rs` which all normalize empty text
                    // to `None`. The literal sentinel `"(no output)"`
                    // then surfaced as the sub-agent's "answer", and the
                    // parent (especially after #1366 phase 1's sync
                    // dispatch) treated that string as the agent's
                    // conclusion — either re-invoking in a loop or acting
                    // on garbage. Fix mirrors `claude_code_src/src/tools/
                    // AgentTool/agentToolUtils.ts::finalizeAgentTool`
                    // (~line 297, also vendored under `peers/`): if the
                    // final assistant turn is empty, walk backward through
                    // history for the most recent assistant text. Falls
                    // through to a structured marker only if the entire
                    // run produced no assistant text at all (which means
                    // something is genuinely wrong, not just a quiet last
                    // turn). #1370 will layer a stricter `complete_task`
                    // contract on top of this; the scan-back stays as the
                    // robust fallback.
                    let result = match response.content.as_deref() {
                        Some(text) if !text.trim().is_empty() => text.to_string(),
                        _ => recover_last_assistant_text(&messages).unwrap_or_else(|| {
                            format!(
                                "[sub-agent '{agent_name}' finished after {iter} turn(s) without \
                                 producing any text response. The model may have hit a \
                                 provider-specific stop condition (e.g. Gemini's bare-stop after \
                                 long tool chains). Try rephrasing the prompt, simplifying the \
                                 task, or switching models.]"
                            )
                        }),
                    };
                    // Release workspace; surface branch hint if agent left changes.
                    let hint = release_workspace(
                        workspace.as_ref(),
                        &sub_session,
                        &effective_root,
                        agent_name,
                        sink,
                    )
                    .await;
                    let result = with_workspace_hint(result, hint);
                    // Cache the result for future identical calls
                    sub_agent_cache.put(agent_name, prompt, &result);
                    return Ok(result);
                }

                for tc in &response.tool_calls {
                    // Sub-agents inherit the parent's approval mode
                    let parsed_args: serde_json::Value =
                        serde_json::from_str(&tc.arguments).unwrap_or_default();
                    // What an edit will change, once, before it runs, as
                    // the main agent's calls carry it.
                    let diff_preview = preview::compute_in(
                        &tc.function_name,
                        &parsed_args,
                        effective_root_ref,
                        notes_vault.as_deref(),
                    )
                    .await;
                    sink.emit(EngineEvent::ToolCallStart {
                        id: tc.id.clone(),
                        name: tc.function_name.clone(),
                        args: parsed_args.clone(),
                        is_sub_agent: true,
                        preview: diff_preview.clone(),
                    });

                    // #1022 B7 (revised): defense-in-depth refusal of
                    // `InvokeAgent` and `AskUser`. Both are filtered from
                    // the sub-agent's `tool_defs` above, so a well-behaved
                    // model never emits them. A misbehaving or scripted
                    // model still might — short-circuit here with a clear
                    // refusal message instead of falling through to
                    // `execute_one_tool` (which would happily recurse for
                    // InvokeAgent) or the registry stub (which returns
                    // confusing `success=false` boilerplate).
                    if tc.function_name == "InvokeAgent" {
                        let refusal = "InvokeAgent is not available inside a sub-agent. \
                                       Sub-agents are autonomous workers and cannot spawn \
                                       further sub-agents. Complete the task directly with \
                                       the tools you have, or report back what additional \
                                       dispatch the parent agent should perform.";
                        sink.emit(EngineEvent::ToolCallResult {
                            id: tc.id.clone(),
                            name: tc.function_name.clone(),
                            output: refusal.to_string(),
                            outcome: ToolOutcome::Declined,
                            exit_code: None,
                            duration_ms: None,
                        });
                        db.insert_message(
                            &sub_session,
                            &Role::Tool,
                            Some(refusal),
                            None,
                            Some(&tc.id),
                            None,
                        )
                        .await?;
                        continue;
                    }
                    // #1325 Phase 5a: SpawnAgent re-maps to InvokeAgent at
                    // dispatch time (`tool_dispatch.rs::execute_one_tool`),
                    // so a rogue or scripted model emitting `SpawnAgent`
                    // would otherwise drive the same unbounded recursion
                    // the InvokeAgent block above prevents. Refuse with
                    // the same shape so the deny-list filter at line 1356
                    // and this defense-in-depth refusal stay symmetric.
                    if tc.function_name == "SpawnAgent" {
                        let refusal = "SpawnAgent is not available inside a sub-agent. \
                                       Sub-agents are autonomous workers and cannot spawn \
                                       further sub-agents. Complete the task directly with \
                                       the tools you have, or report back what additional \
                                       dispatch the parent agent should perform.";
                        sink.emit(EngineEvent::ToolCallResult {
                            id: tc.id.clone(),
                            name: tc.function_name.clone(),
                            output: refusal.to_string(),
                            outcome: ToolOutcome::Declined,
                            exit_code: None,
                            duration_ms: None,
                        });
                        db.insert_message(
                            &sub_session,
                            &Role::Tool,
                            Some(refusal),
                            None,
                            Some(&tc.id),
                            None,
                        )
                        .await?;
                        continue;
                    }
                    if tc.function_name == "AskUser" {
                        let refusal = "AskUser is not available inside a sub-agent. \
                                       Sub-agents have no channel to the user; the parent \
                                       agent gathers any required input before delegating. \
                                       Proceed with the information you already have or \
                                       report what's missing.";
                        sink.emit(EngineEvent::ToolCallResult {
                            id: tc.id.clone(),
                            name: tc.function_name.clone(),
                            output: refusal.to_string(),
                            outcome: ToolOutcome::Declined,
                            exit_code: None,
                            duration_ms: None,
                        });
                        db.insert_message(
                            &sub_session,
                            &Role::Tool,
                            Some(refusal),
                            None,
                            Some(&tc.id),
                            None,
                        )
                        .await?;
                        continue;
                    }

                    // #1022 B14: pre-flight validation — catch obvious errors
                    // (missing path, bad regex, file-cache violations) before
                    // we burn an approval prompt or execute. The top-level
                    // sequential dispatcher does the same; without this the
                    // sub-agent would hit the same class of errors *after*
                    // the user had already approved.
                    let validation_error = tools::validate::validate_with_registry(
                        &tools,
                        &tc.function_name,
                        &parsed_args,
                        effective_root_ref,
                    )
                    .await;

                    // Images the tool returns (Read's for an image file).
                    let mut images = Vec::new();
                    let mut ran = crate::tool_dispatch::Ran::default();
                    let (output, outcome) = if let Some(error) = validation_error {
                        (format!("Validation error: {error}"), ToolOutcome::Error)
                    } else {
                        // The main agent's rules, as Claude Code's sub-agents
                        // inherit the session's mode and rules: what would ask
                        // the main agent asks for a sub-agent too, in the main
                        // session, naming it.
                        let mut approval = trust::check_tool_with_registry(
                            &tc.function_name,
                            &parsed_args,
                            mode,
                            Some(effective_root_ref),
                            &tools,
                        );
                        // Stopping a background process it started is a local
                        // mutation, not the destructive `kill` it reads as:
                        // Auto doesn't ask, as for the main agent.
                        if mode == TrustMode::Auto
                            && approval == ToolApproval::NeedsConfirmation
                            && tc.function_name == "Bash"
                            && crate::tools::shell::signals_only_own_background(
                                &parsed_args,
                                &tools.bg_registry,
                                sub_tx.caller_spawner,
                            )
                        {
                            approval = ToolApproval::AutoApprove;
                        }

                        // A `kill` of the agent's own processes inside a longer
                        // command can't work in the sandbox: say how instead.
                        let own_kill_hint = (mode != TrustMode::Plan
                            && tc.function_name == "Bash")
                            .then(|| {
                                crate::tools::shell::own_kill_in_longer_command(
                                    &parsed_args,
                                    &tools.bg_registry,
                                    sub_tx.caller_spawner,
                                )
                            })
                            .flatten();

                        // A yes "for this session" covers the same command or
                        // file again, whichever agent it was given to.
                        let effect = (approval == ToolApproval::NeedsConfirmation).then(|| {
                            crate::trust::resolve_tool_effect_with_registry(
                                &tc.function_name,
                                &parsed_args,
                                &tools,
                            )
                        });
                        let session_key = effect.and_then(|effect| {
                            trust::session_allow_key(
                                &tc.function_name,
                                &parsed_args,
                                effect,
                                effective_root_ref,
                                notes_vault.as_deref(),
                            )
                        });
                        // Covered by a yes for the session: it runs as
                        // approved, which lets an edit land in the vault.
                        let covered = effect.is_some_and(|effect| {
                            session_allows.covers(
                                &tc.function_name,
                                &parsed_args,
                                effect,
                                effective_root_ref,
                                notes_vault.as_deref(),
                            )
                        });
                        if covered {
                            approval = ToolApproval::AutoApprove;
                        }

                        if let Some(hint) = own_kill_hint {
                            (hint, ToolOutcome::Error)
                        } else {
                            match approval {
                                ToolApproval::AutoApprove => {
                                    // Through `execute_one_tool`, so mutating
                                    // calls invalidate the sub-agent cache and
                                    // Bash output streams (#1022 B6, B7).
                                    let tx = if covered { sub_tx.confirmed() } else { sub_tx };
                                    tool_output(tc, tx, &cancel, &mut images, &mut ran).await
                                }
                                ToolApproval::Blocked => {
                                    let detail =
                                        tools::describe_action(&tc.function_name, &parsed_args);
                                    sink.emit(EngineEvent::ActionBlocked {
                                        tool_call_id: tc.id.clone(),
                                        tool_name: tc.function_name.clone(),
                                        detail,
                                        preview: diff_preview.clone(),
                                    });
                                    (
                                        crate::trust::PLAN_BLOCKED_MESSAGE.to_string(),
                                        ToolOutcome::Declined,
                                    )
                                }
                                ToolApproval::NeedsConfirmation => {
                                    let request = crate::approval_flow::AgentApproval {
                                        agent_name: agent_name.to_string(),
                                        agent_id: background.map(|b| b.id.clone()),
                                        tool_call_id: tc.id.clone(),
                                        tool_name: tc.function_name.clone(),
                                        detail: tools::describe_action(
                                            &tc.function_name,
                                            &parsed_args,
                                        ),
                                        command: tools::approval_command(
                                            &tc.function_name,
                                            &parsed_args,
                                            effective_root_ref,
                                        ),
                                        preview: diff_preview.clone(),
                                        effect: effect.expect("computed for every NeedsConfirmation"),
                                        allow_for_session: session_key.is_some(),
                                        grant_root: trust::grant_root(
                                            &tc.function_name,
                                            &parsed_args,
                                            effective_root_ref,
                                            notes_vault.as_deref(),
                                        ),
                                    };
                                    let asking = crate::approval_flow::AskingAgent {
                                        name: agent_name.to_string(),
                                        id: background.map(|b| b.id.clone()),
                                        waiting: background.map(|b| b.waiting.clone()),
                                    };
                                    use crate::approval_flow::AgentAnswer;
                                    match crate::approval_flow::ask_for_agent(
                                        approver.as_ref(),
                                        &asking,
                                        request,
                                        &cancel,
                                    )
                                    .await
                                    {
                                        AgentAnswer::Stopped => {
                                            ("[cancelled]".to_string(), ToolOutcome::Cancelled)
                                        }
                                        AgentAnswer::Nobody => (
                                            crate::approval_flow::nobody_to_ask(&tc.function_name),
                                            ToolOutcome::Declined,
                                        ),
                                        AgentAnswer::Decided(ApprovalDecision::Approve) => {
                                            let tx = sub_tx.confirmed();
                                            tool_output(tc, tx, &cancel, &mut images, &mut ran).await
                                        }
                                        AgentAnswer::Decided(ApprovalDecision::ApproveForSession) => {
                                            if let Some(key) = session_key {
                                                session_allows.insert(key);
                                            }
                                            let tx = sub_tx.confirmed();
                                            tool_output(tc, tx, &cancel, &mut images, &mut ran).await
                                        }
                                        AgentAnswer::Decided(
                                            ApprovalDecision::Reject | ApprovalDecision::Cancel,
                                        ) => (
                                            "User rejected this action.".to_string(),
                                            ToolOutcome::Declined,
                                        ),
                                        AgentAnswer::Decided(ApprovalDecision::RejectWithFeedback {
                                            feedback,
                                        }) => (
                                            format!(
                                                "User rejected this action with feedback: {feedback}"
                                            ),
                                            ToolOutcome::Declined,
                                        ),
                                        AgentAnswer::Decided(ApprovalDecision::RejectAuto {
                                            reason,
                                        }) => (
                                            format!("[auto-rejected: {reason}]"),
                                            ToolOutcome::Declined,
                                        ),
                                    }
                                }
                            }
                        }
                    };

                    sink.emit(EngineEvent::ToolCallResult {
                        id: tc.id.clone(),
                        name: tc.function_name.clone(),
                        output: output.clone(),
                        outcome,
                        exit_code: ran.exit_code,
                        duration_ms: ran.duration_ms,
                    });
                    let message_id = db
                        .insert_message(
                            &sub_session,
                            &Role::Tool,
                            Some(&output),
                            None,
                            Some(&tc.id),
                            None,
                        )
                        .await?;
                    crate::tool_dispatch::store_tool_images(&*db, &sub_session, message_id, &images)
                        .await?;
                }
            }
            // #1110 + #1135: unreachable in practice. The `for iter in 1u32..`
            // range is unbounded; exits are:
            //   - `return Ok(content)` on a clean (no-tool-calls) response,
            //   - `return Ok(grace_summary)` after the #1135 grace turn,
            //   - `return Ok("[cancelled by parent]")` on parent cancellation,
            //   - `?` on a provider/persistence failure.
            // The grace-turn path guarantees termination within `max_turns + 1`
            // iterations even when the model refuses to stop on its own — the
            // class of bug from #1135.
            unreachable!("sub-agent loop exits via return; the iteration range is unbounded");
        }
        .await;

        if result.is_err() {
            release_workspace(
                workspace.as_ref(),
                &sub_session,
                &effective_root,
                agent_name,
                sink,
            )
            .await;
        }
        result
    }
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

/// `work`'s result, or `None` once `cancel` fires.
///
/// A sub-agent holds a workspace that only its own cancel path gives back, so
/// it can't sit on something that doesn't listen for the cancel. If it did,
/// the turn's [`crate::inference::CANCEL_GRACE`] would drop it, workspace and
/// all.
async fn unless_cancelled<T>(
    cancel: &CancellationToken,
    work: impl std::future::Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => None,
        result = work => Some(result),
    }
}

/// Run one tool for a sub-agent. A cancel drops the call, which kills any
/// command it's running, and the loop's cancel check does the rest.
async fn tool_output(
    tc: &crate::providers::ToolCall,
    tx: crate::turn_context::ToolExecutionContext<'_>,
    cancel: &CancellationToken,
    images: &mut Vec<crate::providers::ImageData>,
    ran: &mut crate::tool_dispatch::Ran,
) -> (String, ToolOutcome) {
    match unless_cancelled(cancel, execute_one_tool(tc, tx)).await {
        Some((_id, result, success, _full, returned, how)) => {
            *images = returned;
            *ran = how;
            (result, success.into())
        }
        None => ("[cancelled]".to_string(), ToolOutcome::Cancelled),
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

/// What a sub-agent run on the main loop returns: its last answer, marked
/// partial when it stopped at its step limit with work left, as Claude Code
/// returns a sub-agent cut off at its `maxTurns`.
fn final_answer(history: &[koda_state::db::Message], agent_name: &str, limit: u32) -> String {
    let replies = history.iter().filter(|m| m.role == Role::Assistant).count();
    let finished = history
        .last()
        .is_some_and(|m| m.role == Role::Assistant && m.tool_calls.is_none());
    let at_limit = !finished && replies >= limit as usize;
    let text = history
        .iter()
        .rev()
        .filter(|m| m.role == Role::Assistant)
        .find_map(|m| {
            m.content
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
        });
    let partial = format!(
        "[partial: sub-agent '{agent_name}' stopped at its limit of {limit} steps before it \
         finished]"
    );
    match (at_limit, text) {
        (true, Some(text)) => format!("{text}\n\n{partial}"),
        (true, None) => partial,
        (false, Some(text)) => text,
        (false, None) => format!(
            "[sub-agent '{agent_name}' finished without producing any text response. Try \
             rephrasing the prompt, simplifying the task, or switching models.]"
        ),
    }
}

/// Walk `messages` backward and return the most recent assistant
/// message's non-empty trimmed text content, if any.
///
/// **#1369**: used as a fallback when the final LLM response in a
/// sub-agent loop comes back with neither tool calls nor text
/// content (a documented Gemini behavior, but reachable from any
/// provider per `providers/{anthropic,gemini,openai_compat}.rs`
/// which all normalize empty content to `None`). Pre-fix the
/// dispatch loop returned the literal sentinel `"(no output)"`
/// here, which the parent then mis-treated as the sub-agent's
/// actual answer.
///
/// Mirrors the pattern from `claude_code_src/src/tools/AgentTool/
/// agentToolUtils.ts::finalizeAgentTool` (~line 297, also vendored
/// at `peers/claude_code_src/`):
///
/// > *"If the final assistant message is a pure tool_use block
/// > (loop exited mid-turn), fall back to the most recent
/// > assistant message that has text content."*
///
/// Filters out empty / whitespace-only content so a `Some("")`
/// row from the DB doesn't shadow earlier real text. Stops at
/// the first hit (most recent, which is what the model is most
/// likely treating as its conclusion).
///
/// Returns `None` only if the entire run produced no assistant
/// text — which means something is genuinely wrong (e.g. the
/// model never said anything, only called tools). Caller surfaces
/// a structured error in that case rather than an empty string.
fn recover_last_assistant_text(messages: &[ChatMessage]) -> Option<String> {
    messages
        .iter()
        .rev()
        .filter(|m| m.role == "assistant")
        .find_map(|m| {
            m.content
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(|t| t.to_string())
        })
}

/// `InvokeAgent { run_in_background: true }`: start the sub-agent and
/// return its id at once, as Claude Code's `Agent` does in the background.
/// It reports through a notice when it finishes
/// ([`crate::tools::bg_agents::notice_text`]).
pub(crate) fn start_background(tx: &ToolExecutionContext<'_>, arguments: &str) -> Result<String> {
    let args: serde_json::Value = serde_json::from_str(arguments)?;
    let turn = tx.turn;
    let agent_name = parse_agent_name_required(&args, turn.project_root)?;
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
            "Sent. Agent {to} is running and reads your message at its next step."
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
        Delivery::Unknown => anyhow::bail!(
            "No background agent {to}. SendMessage reaches agents started with \
             InvokeAgent{{run_in_background: true}}, by the id it returned."
        ),
        Delivery::Full => anyhow::bail!(
            "{} background agents are already running, the most at once; agent {to} can \
             continue once one finishes.",
            crate::tools::bg_agents::MAX_RUNNING
        ),
        Delivery::NoSession => anyhow::bail!(
            "Agent {to} ended before it began work, so there is nothing to continue. Start a \
             new agent instead."
        ),
    }
}

/// A background agent's sink: of its events only which agent it is and the
/// tokens each model call used reach the session's sink, as a sub-agent's of
/// `parent`, so the session's usage and its breakdown by agent count them, as
/// Claude Code counts a background agent's. The rest is dropped: its report
/// arrives as a notice.
struct UsageSink {
    session: Option<std::sync::Arc<dyn crate::engine::EngineSink>>,
    parent: String,
}

impl crate::engine::EngineSink for UsageSink {
    fn emit(&self, event: EngineEvent) {
        if matches!(
            event,
            EngineEvent::SubAgentStart { .. } | EngineEvent::ModelUsage { .. }
        ) && let Some(session) = &self.session
        {
            session.emit_child(&self.parent, event);
        }
    }

    fn emit_child(&self, _parent: &str, event: EngineEvent) {
        self.emit(event);
    }

    /// It asks through the session's approver, in the session's client,
    /// so someone can answer where the session has someone.
    fn can_ask(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.can_ask())
    }
}

/// Run `run` of a background agent on its own task, with owned copies of
/// what the turn lends a blocking call. It sends nothing to the session's
/// event stream, whose turns it outlives: its answer arrives as a notice.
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
    let session_id = turn.session_id.to_string();
    let bg_agents = std::sync::Arc::clone(turn.bg_agents);
    let mode = turn.mode;
    let web_search_budget = turn.tools.web_search_budget();
    let caller_spawner = tx.caller_spawner;
    let parent_cache = turn.tools.file_read_cache();
    let policy = turn.tools.sandbox_policy().clone();
    let table = std::sync::Arc::downgrade(agents);
    let approver = turn.tools.approver();
    let network = Network::of(turn.tools);
    let notes_vault = turn.tools.notes_vault();
    let mcp = turn.tools.mcp_manager();
    let session_sink = turn.tools.session_sink();
    // The session's "allow for session" set, shared.
    let allows = turn.session_allows.clone();
    let background = Background {
        id: run.id.clone(),
        inbox: std::sync::Arc::clone(&run.inbox),
        session: std::sync::Arc::clone(&run.session),
        waiting: std::sync::Arc::clone(&run.waiting),
    };
    let finished = run.clone();
    let task = async move {
        // Its steps don't go to the conversation, whose turns it outlives;
        // what it spends does, to the session's totals under its name.
        let sink = UsageSink {
            session: session_sink,
            parent: format!("agent-{}", finished.id),
        };
        // A background agent is never answered from the result cache:
        // continued or messaged, it isn't the same call twice.
        let cache = crate::sub_agent_cache::SubAgentCache::new();
        let parent = Parent {
            project_root: &project_root,
            config: &config,
            db: &db,
            session_id: &session_id,
            sink: &sink,
            cancel: finished.cancel.clone(),
            sub_agent_cache: &cache,
            bg_agents: &bg_agents,
            mode,
            session_allows: &allows,
            web_search_budget,
            caller_spawner,
            approver,
            network,
            notes_vault,
            mcp: mcp.clone(),
        };
        let result = execute_sub_agent(
            parent,
            &arguments,
            Some(parent_cache),
            &policy,
            None,
            Some(&background),
        )
        .await;
        if let Some(table) = table.upgrade() {
            table.finish(&finished, result);
        }
    };
    // Boxed: the sub-agent's future names this one's type through
    // `execute_one_tool`, as the blocking call's does.
    let task: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> = Box::pin(task);
    let handle = tokio::spawn(task);
    agents.attach(&run, tokio_util::task::AbortOnDropHandle::new(handle));
}

#[cfg(test)]
mod recover_last_assistant_text_tests {
    //! **#1369** regression tests for [`super::recover_last_assistant_text`].
    //!
    //! The helper guards the post-#1366-phase-1 sub-agent dispatch
    //! path: when the final LLM response in a sub-agent loop comes
    //! back with neither tool calls nor text content, the dispatcher
    //! falls back to scanning prior assistant turns for the most
    //! recent useful text. Pre-#1369 this branch returned the bare
    //! sentinel `"(no output)"`, which the parent (post-sync-dispatch)
    //! treated as the sub-agent's actual answer — producing the
    //! parent-loops-on-junk behavior reported in the #1366 phase-1
    //! validation. Pinning the helper directly is much cheaper and
    //! more legible than an end-to-end dispatch test, since the
    //! actual integration sits inside the 1300-line
    //! `execute_sub_agent` loop and would need a mock provider that
    //! returns `LlmResponse { content: None, tool_calls: vec![] }`.

    use super::recover_last_assistant_text;
    use crate::providers::ChatMessage;

    fn assistant(text: &str) -> ChatMessage {
        ChatMessage::text("assistant", text)
    }

    fn user(text: &str) -> ChatMessage {
        ChatMessage::text("user", text)
    }

    fn system(text: &str) -> ChatMessage {
        ChatMessage::text("system", text)
    }

    fn assistant_no_content() -> ChatMessage {
        // Mirrors what the DB-load path produces for a tool-call-only
        // assistant turn: role is "assistant" but `content` is `None`.
        ChatMessage {
            role: "assistant".to_string(),
            content: None,
            tool_calls: None,
            tool_call_id: None,
            images: None,
            reasoning: None,
            thinking_blocks: None,
        }
    }

    /// Happy path: most recent assistant turn has text — use it.
    /// This shouldn't actually be hit by the dispatcher (the dispatcher
    /// only calls the helper when the LATEST response is empty), but
    /// pinning it keeps the helper's contract self-consistent: "return
    /// the most recent assistant text" with no special edge for
    /// position.
    #[test]
    fn returns_most_recent_assistant_text_when_present() {
        let messages = vec![
            system("you are an explorer agent"),
            user("explore the repo"),
            assistant("I'll start by listing files."),
            assistant("I found three Rust crates."),
        ];
        assert_eq!(
            recover_last_assistant_text(&messages),
            Some("I found three Rust crates.".to_string())
        );
    }

    /// The bug we're actually fixing: latest assistant turn is
    /// content-less (a pure tool-call row from the DB load path),
    /// so we walk further back and surface the prior turn's text.
    /// Mirrors claude_code_src's framing: "If the final assistant
    /// message is a pure tool_use block (loop exited mid-turn),
    /// fall back to the most recent assistant message that has
    /// text content."
    #[test]
    fn skips_content_less_assistant_turns_and_finds_earlier_text() {
        let messages = vec![
            system("you are an explorer agent"),
            user("explore the repo"),
            assistant("I see three crates: koda-core, koda-cli, koda-sandbox."),
            assistant_no_content(), // pure tool-call turn
            assistant_no_content(), // another pure tool-call turn
        ];
        assert_eq!(
            recover_last_assistant_text(&messages),
            Some("I see three crates: koda-core, koda-cli, koda-sandbox.".to_string())
        );
    }

    /// Whitespace-only content must NOT shadow earlier real text.
    /// Without the `.trim().is_empty()` guard, a `Some("   \n")` row
    /// from a quirky provider would short-circuit the scan and
    /// surface a useless string — same UX failure as the original
    /// `(no output)` bug, just in disguise.
    #[test]
    fn whitespace_only_content_does_not_shadow_earlier_real_text() {
        let messages = vec![
            user("explore"),
            assistant("Found Cargo.toml and src/lib.rs."),
            assistant("   \n  \t  "), // whitespace-only — must be skipped
        ];
        assert_eq!(
            recover_last_assistant_text(&messages),
            Some("Found Cargo.toml and src/lib.rs.".to_string())
        );
    }

    /// Returned text must come back trimmed. The dispatcher uses the
    /// return value verbatim as the sub-agent's tool-result string;
    /// leading/trailing whitespace would render oddly in the parent's
    /// transcript and burn tokens for nothing.
    #[test]
    fn returned_text_is_trimmed() {
        let messages = vec![
            user(""),
            assistant("   final answer with surrounding whitespace.   "),
        ];
        assert_eq!(
            recover_last_assistant_text(&messages),
            Some("final answer with surrounding whitespace.".to_string())
        );
    }

    /// User and system turns with text are NOT recovery candidates.
    /// Surfacing the user's prompt back to the parent as the sub-agent's
    /// "answer" would be actively misleading — the parent might think
    /// the sub-agent agreed with the prompt verbatim. System turns are
    /// scaffolding, not content. Both must be filtered.
    #[test]
    fn ignores_user_and_system_messages() {
        let messages = vec![
            system("You are explorer. You MUST summarize at the end."),
            user("please explore the repo and tell me what you find"),
            // No assistant text at all.
        ];
        assert_eq!(recover_last_assistant_text(&messages), None);
    }

    /// No assistant text anywhere → caller surfaces a structured
    /// marker. The helper signals this case with `None`, NOT with an
    /// empty `Some("")` (which would re-introduce the bug).
    #[test]
    fn returns_none_when_no_assistant_text_anywhere() {
        let messages = vec![
            system("explorer prompt"),
            user("explore"),
            assistant_no_content(),
            assistant_no_content(),
        ];
        assert_eq!(recover_last_assistant_text(&messages), None);
    }

    /// Empty input slice → `None`. Pin the obvious edge so a future
    /// refactor that swaps `iter().rev()` for some indexed access
    /// doesn't panic in the wild.
    #[test]
    fn returns_none_for_empty_messages() {
        assert_eq!(recover_last_assistant_text(&[]), None);
    }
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
mod unless_cancelled_tests {
    use super::unless_cancelled;
    use tokio_util::sync::CancellationToken;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancel_abandons_the_work() {
        let cancel = CancellationToken::new();
        let waiting = unless_cancelled(&cancel, std::future::pending::<()>());
        cancel.cancel();
        assert_eq!(waiting.await, None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_token_never_starts_the_work() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert_eq!(unless_cancelled(&cancel, async { 1 }).await, None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn finished_work_keeps_its_result() {
        let cancel = CancellationToken::new();
        assert_eq!(unless_cancelled(&cancel, async { 1 }).await, Some(1));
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
        let name = parse_agent_name_required(&json!({"agent_name": "explore"}), root())
            .expect("explore must parse");
        assert_eq!(name, "explore");
    }

    #[test]
    fn trims_surrounding_whitespace() {
        // Models occasionally emit `"  explore  "` from sloppy
        // template interpolation. Accept it rather than reject.
        let name = parse_agent_name_required(&json!({"agent_name": "  explore  "}), root())
            .expect("trimmed string must parse");
        assert_eq!(name, "explore");
    }

    #[test]
    fn rejects_missing_field_with_actionable_hint() {
        let err = parse_agent_name_required(&json!({"prompt": "x"}), root())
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
        let err = parse_agent_name_required(&json!({"agent_name": null}), root())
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
            let err = parse_agent_name_required(&json!({"agent_name": empty}), root())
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
            let err = parse_agent_name_required(&value, root())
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
        let hint = available_agents_hint(root());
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
    //! The bug-review session that opened #1232 logged:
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
    use super::Network;
    use crate::tools::ToolRegistry;

    /// A sub-agent's commands go through the session's proxies, and its
    /// network questions go where the parent's do: with no proxy its Bash
    /// had the network unfiltered.
    #[test]
    fn a_sub_agent_uses_the_sessions_proxies() {
        let dir = tempfile::tempdir().unwrap();
        let parent = ToolRegistry::new(dir.path().to_path_buf(), 100_000);
        parent.set_proxy_port(Some(4001));
        parent.set_socks5_port(Some(4002));
        let child =
            Network::of(&parent).attach(ToolRegistry::new(dir.path().to_path_buf(), 100_000));
        assert_eq!(child.proxy_port(), Some(4001));
        assert_eq!(child.socks5_port(), Some(4002));
        assert!(std::sync::Arc::ptr_eq(
            &child.network_approvals(),
            &parent.network_approvals()
        ));
    }
}
