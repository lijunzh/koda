//! Read-only tool metadata catalog (#1265 item 5, PR-1/N).
//!
//! # Why this module exists
//!
//! Pre-#1265, [`crate::tools::ToolRegistry`] was a 1662-LOC god-object
//! that owned everything tool-related: built-in definitions, the
//! filesystem trait object, the undo stack, the file-read cache, the
//! database/thread handles, the skill registry, output caps, the
//! background-process registry, trust mode, sandbox policy, the MCP
//! manager handle, and per-thread proxy ports — *plus* every tool's
//! execution body in a single 400-line `match`.
//!
//! That mass smelled bad in three concrete ways:
//!
//! 1. **Read-vs-write coupling.** Pure read-only callers (tests that
//!    just want a definition list, the engine's prompt-builder asking
//!    "what tools exist?") had to construct a full registry with FS,
//!    proxy, MCP, and undo state they'd never touch.
//! 2. **Over-broad lock surface.** Several `RwLock<...>` slots
//!    (`mcp_manager`, `proxy_port`, `socks5_port`, `db`, `thread_id`)
//!    coexisted on the same struct so a contention bug in one field's
//!    consumer was impossible to scope to that consumer.
//! 3. **Test fixtures had to mock everything.** Wiring tests for "is
//!    every built-in tool registered?" pulled in skill discovery, FS
//!    initialization, and undo-stack construction.
//!
//! # What this PR does
//!
//! Introduces [`ToolCatalog`] — a focused type that owns *only* the
//! read-only metadata side of the registry:
//!
//! - The map of built-in [`ToolDefinition`]s, populated once at
//!   construction by aggregating each tool sub-module's
//!   `definitions()` function.
//! - The MCP manager handle (a hot-pluggable slot, populated after
//!   MCP servers connect).
//! - Methods that read those two things: name lookup, allowlist /
//!   denylist filtering, MCP-aware effect classification.
//!
//! [`ToolRegistry`] now *composes* one of these via a `catalog` field
//! and delegates the corresponding methods. The public API of
//! `ToolRegistry` is byte-for-byte unchanged in this PR; behavior is
//! preserved exactly. Subsequent PRs in the stack will migrate
//! callers that don't need a full registry to use `ToolCatalog`
//! directly, shrinking `ToolRegistry`'s blast radius incrementally.
//!
//! # Why this PR is types-only
//!
//! Same playbook as the TurnContext stack (#1287 → #1288 → #1290):
//! introducing the type with full delegation in PR-1 means CI proves
//! "no behavior changed" before any caller migration starts. If
//! something here is wrong, the broken test is in the catalog
//! module, not in 30 unrelated call sites.
//!
//! [`ToolRegistry`]: crate::tools::ToolRegistry
//! [`ToolDefinition`]: crate::providers::ToolDefinition

use crate::providers::ToolDefinition;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, RwLock};

use super::{
    DynTool, Tool, ToolEffect, agent, ask_user, bg_agents, boxed, calendar, file_tools,
    folder_request, glob_tool, goal, grep, jobs, mail, messages, monitor, recall, shell,
    skill_tools, spawn_agent, thread_archive, thread_messages, todo, web_fetch, web_search,
    wrap_up, write_stdin,
};

/// The read-only metadata side of [`crate::tools::ToolRegistry`].
///
/// Owns the built-in tool definition map and the MCP manager slot.
/// Does **not** own filesystem state, caches, thread/DB
/// handles, or proxy ports — those stay on `ToolRegistry` because
/// they're either mutable per-turn or only meaningful during
/// execution.
///
/// ## Threading model
///
/// `definitions` is immutable after `new()` so requires no
/// synchronization. `mcp_manager` is a `std::sync::RwLock` slot so
/// late attachment (after MCP servers connect) doesn't require
/// `&mut self`. Read-side contention is negligible because writers
/// only fire at MCP-server-lifecycle boundaries (connect / refresh /
/// disconnect), not on every tool invocation.
///
/// ## Construction cost
///
/// `new()` walks every per-tool `definitions()` function and inserts
/// the results into a `BTreeMap`. That's O(builtin_tool_count) and
/// happens once per registry creation. Cheap enough that we don't
/// bother lazy-initializing.
pub struct ToolCatalog {
    /// All built-in tool definitions, keyed by tool name. Populated
    /// at construction time by [`Self::new`]; never mutated. A
    /// `BTreeMap` so the model gets the tools in the same order in every
    /// process: the list is part of every request.
    definitions: BTreeMap<String, ToolDefinition>,

    /// Migrated built-in tools (#1265 item 5, PR-4..PR-N), keyed by
    /// name. Each entry implements [`Tool`] and is the authoritative
    /// source for that tool's classification and execution.
    ///
    /// Coexists with [`Self::definitions`] during the migration
    /// window: callers that need a definition look it up there
    /// (where every tool's def lives, migrated or not), and callers
    /// that dispatch execution check this map first — a hit means
    /// "call `Tool::execute`", a miss means "fall through to the
    /// legacy match arm in `ToolRegistry::execute`". After all
    /// tools migrate, the legacy match disappears and the
    /// `definitions` map will be derived from `tools` (cleanup PR).
    ///
    /// Stored as `HashMap<&'static str, DynTool>` because every tool
    /// name is a string literal returned by `Tool::name()`. Avoids
    /// allocating a `String` key per registration.
    tools: HashMap<&'static str, DynTool>,

    /// Hot-pluggable MCP manager handle. `None` until
    /// [`Self::set_mcp_manager`] is called by `KodaThread::new`
    /// after MCP servers have connected. The outer `RwLock` allows
    /// late attachment without `&mut self`; the inner
    /// `tokio::sync::RwLock` is the manager's own concurrency
    /// primitive (it serves async readers from tool dispatch).
    mcp_manager: RwLock<Option<Arc<tokio::sync::RwLock<crate::mcp::McpManager>>>>,
}

impl ToolCatalog {
    /// Build a fresh catalog containing every built-in tool's
    /// definitions. The MCP slot starts empty and is filled later via
    /// [`Self::set_mcp_manager`].
    ///
    /// Definition aggregation pattern: each tool sub-module exposes a
    /// `definitions() -> Vec<ToolDefinition>` (or `definition() ->
    /// ToolDefinition` for single-def modules like `recall`) — this
    /// method walks them all and inserts into the map. Adding a new
    /// built-in tool means: define the function in your sub-module,
    /// then add one `for def in mymod::definitions() { ... }` block
    /// here. The audit's acceptance criterion ("adding a simple
    /// built-in tool requires one module plus one registration line")
    /// is partially met by the existing per-module `definitions()`
    /// pattern; this PR doesn't change that surface.
    pub fn new() -> Self {
        let mut definitions = BTreeMap::new();

        // Register all built-in tools. Registration order doesn't
        // matter: the map keeps them sorted by name.
        for def in file_tools::definitions() {
            definitions.insert(def.name.clone(), def);
        }
        for def in grep::definitions() {
            definitions.insert(def.name.clone(), def);
        }
        for def in shell::definitions() {
            definitions.insert(def.name.clone(), def);
        }
        for def in agent::definitions() {
            definitions.insert(def.name.clone(), def);
        }
        // Pre-#1325 Phase 5b also registered `bg_task_tools::definitions()`
        // (ListBackgroundTasks/CancelTask/WaitTask). Phase 5b retired
        // those LLM-facing tools — see `tools/mod.rs` for the rationale.
        for def in ask_user::definitions() {
            definitions.insert(def.name.clone(), def);
        }
        for def in glob_tool::definitions() {
            definitions.insert(def.name.clone(), def);
        }
        for def in web_fetch::definitions() {
            definitions.insert(def.name.clone(), def);
        }
        for def in web_search::definitions() {
            definitions.insert(def.name.clone(), def);
        }
        for def in wrap_up::definitions() {
            definitions.insert(def.name.clone(), def);
        }
        for def in todo::definitions() {
            definitions.insert(def.name.clone(), def);
        }
        for def in goal::definitions() {
            definitions.insert(def.name.clone(), def);
        }
        for def in skill_tools::definitions() {
            definitions.insert(def.name.clone(), def);
        }
        // #1325 Phase 5a: SpawnAgent — codex v2 compatible peer-spawn.
        // Intercepted by `tool_dispatch.rs` like `InvokeAgent`.
        for def in spawn_agent::definitions() {
            definitions.insert(def.name.clone(), def);
        }
        // RecallContext is a singleton (not a `Vec`) — it has a
        // single canonical definition and the sub-module reflects
        // that with `definition()` instead of `definitions()`.
        let recall_def = recall::definition();
        definitions.insert(recall_def.name.clone(), recall_def);
        // Other threads' conversations.
        for def in thread_archive::definitions() {
            definitions.insert(def.name.clone(), def);
        }
        let folder_request = folder_request::RequestFolderAccessTool.definition();
        definitions.insert(folder_request.name.clone(), folder_request);
        for def in [
            calendar::ReadCalendarTool.definition(),
            mail::SearchMailTool.definition(),
            mail::ReadMailTool.definition(),
            messages::ReadMessagesTool.definition(),
        ] {
            definitions.insert(def.name.clone(), def);
        }
        let schedule_job = jobs::ScheduleJobTool.definition();
        definitions.insert(schedule_job.name.clone(), schedule_job);
        // Writing to other threads.
        for def in [
            thread_messages::ListProjectsTool.definition(),
            thread_messages::StartThreadTool.definition(),
            thread_messages::MessageThreadTool.definition(),
        ] {
            definitions.insert(def.name.clone(), def);
        }
        // Typing into a background command's terminal.
        let write_stdin_def = write_stdin::WriteStdinTool.definition();
        definitions.insert(write_stdin_def.name.clone(), write_stdin_def);
        // Watching a command's output, and stopping background work.
        for def in [
            monitor::MonitorTool.definition(),
            monitor::TaskStopTool.definition(),
            bg_agents::SendMessageTool.definition(),
        ] {
            definitions.insert(def.name.clone(), def);
        }

        // Tools migrated onto the `Tool` trait. PR-4 introduces the
        // file-ops cohort. Subsequent PRs (5..8) register the search,
        // bash, misc, and meta cohorts here; the cleanup PR drops
        // the legacy match arms in `ToolRegistry::execute` and the
        // duplicated `is_mutating_tool` / `extract_file_path` lists.
        //
        // Each `boxed(...)` cost is a single allocation at construction
        // time — negligible compared to the rest of thread start-up.
        let mut tools: HashMap<&'static str, DynTool> = HashMap::new();
        for tool in [
            boxed(file_tools::ReadTool),
            boxed(file_tools::WriteTool),
            boxed(file_tools::EditTool),
            boxed(file_tools::ListTool),
            // PR-5: search cohort.
            boxed(grep::GrepTool),
            boxed(glob_tool::GlobTool),
            // PR-6: shell.
            boxed(shell::BashTool),
            boxed(write_stdin::WriteStdinTool),
            boxed(monitor::MonitorTool),
            boxed(monitor::TaskStopTool),
            boxed(bg_agents::SendMessageTool),
            // PR-7: misc cohort.
            boxed(web_fetch::WebFetchTool),
            boxed(web_search::WebSearchTool),
            boxed(todo::TodoWriteTool),
            boxed(goal::GetGoalTool),
            boxed(goal::CreateGoalTool),
            boxed(goal::UpdateGoalTool),
            boxed(recall::RecallContextTool),
            boxed(thread_archive::SearchThreadsTool),
            boxed(thread_archive::ReadThreadTool),
            boxed(jobs::ScheduleJobTool),
            boxed(folder_request::RequestFolderAccessTool),
            boxed(calendar::ReadCalendarTool),
            boxed(mail::SearchMailTool),
            boxed(mail::ReadMailTool),
            boxed(messages::ReadMessagesTool),
            boxed(thread_messages::ListProjectsTool),
            boxed(thread_messages::StartThreadTool),
            boxed(thread_messages::MessageThreadTool),
            // PR-8: meta cohort. `InvokeAgent` and `AskUser` are
            // intercepted upstream of the registry; their trait
            // impls preserve the pre-#1265 "should not be reached"
            // failure path so the catalog stays complete.
            boxed(agent::ListAgentsTool),
            boxed(agent::InvokeAgentTool),
            boxed(skill_tools::ListSkillsTool),
            boxed(skill_tools::ActivateSkillTool),
            boxed(ask_user::AskUserTool),
            boxed(wrap_up::WrapUpTool),
            // Pre-#1325 Phase 5b also registered the bg-task trio
            // (ListBackgroundTasks/CancelTask/WaitTask) as placeholder
            // trait impls — dispatch went through a special branch in
            // `tool_dispatch.rs::execute_one_tool` because they needed
            // `Arc<ChildAgentRegistry>` not held by ToolRegistry. Phase
            // 5b retired the trio; registries themselves are still
            // used by the TUI overlay.
            // #1325 Phase 5a: SpawnAgent — intercepted by tool_dispatch.rs.
            boxed(spawn_agent::SpawnAgentTool),
        ] {
            tools.insert(tool.name(), tool);
        }

        Self {
            definitions,
            tools,
            mcp_manager: RwLock::new(None),
        }
    }

    /// Attach an MCP connection manager. Called once per thread,
    /// after MCP servers have connected and discovered their tools.
    ///
    /// Lock-poisoning policy: if the inner `RwLock` is poisoned we
    /// silently keep the previous value. Matches the precedent set
    /// by the pre-#1265 `set_mcp_manager` on `ToolRegistry` — a
    /// poisoned lock means another thread already panicked, and
    /// piling on with our own panic just makes the ultimate
    /// diagnosis harder.
    pub fn set_mcp_manager(&self, manager: Arc<tokio::sync::RwLock<crate::mcp::McpManager>>) {
        if let Ok(mut guard) = self.mcp_manager.write() {
            *guard = Some(manager);
        }
    }

    /// Read the currently-attached MCP manager, if any. Returns a
    /// cloned `Arc` so callers can hold it across `.await` points
    /// without keeping the catalog's `RwLock` read guard live.
    pub fn mcp_manager(&self) -> Option<Arc<tokio::sync::RwLock<crate::mcp::McpManager>>> {
        self.mcp_manager.read().ok().and_then(|g| g.clone())
    }

    /// Classify a tool into its [`ToolEffect`], using MCP annotations
    /// when available. **Name-only** classification — see
    /// [`Self::classify_call`] for the input-aware variant that
    /// makes `Bash` discriminate between `echo hi` and `rm -rf`.
    ///
    /// - **Built-in tools** delegate to [`Tool::classify`] with
    ///   `Value::Null` as args. For args-insensitive tools this is
    ///   identical to the per-call result; for `Bash` it returns
    ///   the defensive default (`Destructive`), matching the legacy
    ///   conservative-default behavior.
    /// - **MCP tools** look up cached annotations on the manager.
    /// - If we *think* a name is an MCP tool but the manager isn't
    ///   attached or its lock is contended, we fall back to
    ///   [`ToolEffect::RemoteAction`] — a defensible "side effects
    ///   somewhere remote" guess that errs toward asking for approval.
    /// - **Unknown** built-in names default to
    ///   [`ToolEffect::LocalMutation`] (matches pre-#1265 default).
    pub fn classify_tool_with_mcp(&self, name: &str) -> ToolEffect {
        self.classify_call(name, &serde_json::Value::Null)
    }

    /// Per-call classification — the canonical entry point post-#1265
    /// PR-9 cleanup.
    ///
    /// Routing:
    /// - MCP tool name → manager annotation, falling back to
    ///   `RemoteAction` when the manager isn't reachable.
    /// - Registered built-in → [`Tool::classify`]. This is the
    ///   only path that sees `args`, so `BashTool` can examine the
    ///   command string and return `ReadOnly` for `echo hi` and
    ///   `Destructive` for `rm -rf`.
    /// - Unknown name → `LocalMutation` (conservative; preserves
    ///   pre-#1265 default).
    ///
    /// Replaces the legacy `tools::classify_tool(name)` free function
    /// (deleted in PR-9 of #1265 item 5).
    pub fn classify_call(&self, name: &str, args: &serde_json::Value) -> ToolEffect {
        if crate::mcp::resource_tools::is_resource_tool(name) {
            return ToolEffect::ReadOnly;
        }
        if crate::mcp::is_mcp_tool_name(name) {
            if let Some(mgr) = self.mcp_manager()
                && let Ok(mgr) = mgr.try_read()
            {
                return mgr.classify_tool(name);
            }
            return ToolEffect::RemoteAction;
        }
        match self.get_tool(name) {
            Some(tool) => tool.classify(args),
            None => ToolEffect::LocalMutation,
        }
    }

    /// Convenience: `true` iff [`Self::classify_call`] returns
    /// anything other than [`ToolEffect::ReadOnly`].
    ///
    /// Replaces the legacy `tools::is_mutating_tool(name)` free
    /// function. New callers should prefer this method because it
    ///`args` (so `Bash { command: "echo hi" }` correctly
    /// returns `false`).
    pub fn is_mutating_call(&self, name: &str, args: &serde_json::Value) -> bool {
        self.classify_call(name, args).is_mutating()
    }

    /// Process-wide default catalog. Built once on first access and
    /// reused. The catalog is dependency-free at construction
    /// (`ToolCatalog::new()` just registers built-ins into a HashMap),
    /// so the static is cheap to keep around.
    ///
    /// Used by [`crate::trust`] for the no-registry classification
    /// fallback. Production code with a real `ToolRegistry` should
    /// prefer the registry's catalog (it carries the MCP manager).
    pub fn default_static() -> &'static Self {
        use std::sync::OnceLock;
        static CATALOG: OnceLock<ToolCatalog> = OnceLock::new();
        CATALOG.get_or_init(ToolCatalog::new)
    }

    /// Sorted list of every registered built-in tool name. Used by
    /// wiring tests to verify every tool sub-module is plumbed in.
    /// Sort is stable+lexicographic so test snapshots don't churn.
    pub fn all_builtin_tool_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.definitions.keys().cloned().collect();
        names.sort();
        names
    }

    /// Whether a name maps to a known built-in tool. Does **not**
    /// consult MCP — call sites that want MCP awareness should also
    /// check `mcp_manager().map(|m| m.try_read().has_tool(name))` or
    /// rely on [`Self::get_definitions`] which merges both sources.
    pub fn has_tool(&self, name: &str) -> bool {
        self.definitions.contains_key(name)
    }

    /// Look up a migrated [`Tool`] by name.
    ///
    /// Returns `Some(&dyn Tool)` for tools that have been migrated
    /// onto the trait (#1265 item 5, PR-4..PR-N) and `None` for
    /// tools still dispatched via the legacy `match` arm in
    /// [`crate::tools::ToolRegistry::execute`]. The caller is expected
    /// to fall through to the legacy path on `None`.
    ///
    /// **Not** the same as [`Self::has_tool`] — a tool can be
    /// known to the catalog (definition registered) without yet
    /// being trait-migrated. The two checks converge after the
    /// cleanup PR removes the legacy dispatch.
    pub fn get_tool(&self, name: &str) -> Option<&dyn Tool> {
        self.tools.get(name).map(|boxed| &**boxed as &dyn Tool)
    }

    /// Filtered view of all tool definitions (built-ins + MCP).
    ///
    /// - `denied` comes first: a tool it names is never offered.
    /// - `allowed` non-empty → of the rest, only the tools it names.
    /// - Both empty → all tools.
    ///
    /// MCP tools are appended after built-ins. Without an allowlist each
    /// group is sorted by name; with one, tools come in the allowlist's
    /// order. The order must not change between processes: the model
    /// reads the list in this order, and it leads every request, so a
    /// new order also misses the provider's prompt cache.
    pub fn get_definitions(&self, allowed: &[String], denied: &[String]) -> Vec<ToolDefinition> {
        let mut defs = self.builtin_definitions(allowed, denied);
        defs.extend(self.mcp_definitions(allowed, denied));
        defs
    }

    /// The built-in tools' definitions, under the same allow/deny lists as
    /// [`Self::get_definitions`]: a request adds the MCP servers' own as
    /// they stand when it is built ([`mcp_request`]).
    pub fn builtin_definitions(
        &self,
        allowed: &[String],
        denied: &[String],
    ) -> Vec<ToolDefinition> {
        let mut defs: Vec<ToolDefinition> = if allowed.is_empty() {
            self.definitions.values().cloned().collect()
        } else {
            // Two entries can name one tool, and a request takes each once.
            let mut taken = HashSet::new();
            allowed
                .iter()
                .filter_map(|entry| self.definitions.get(without_specifier(entry)))
                .filter(|def| taken.insert(def.name.as_str()))
                .cloned()
                .collect()
        };
        defs.retain(|d| lists_have(&d.name, allowed, denied));
        defs
    }

    /// The connected MCP servers' tool definitions, sorted by name, with
    /// the same allow/deny semantics as [`Self::get_definitions`].
    ///
    /// Servers connect after the agent is built, and `/mcp` can add or drop
    /// them mid-thread, so callers take this per turn rather than caching
    /// it with the built-ins. Not for a request: this skips a manager that
    /// is busy, and a request waits for it with [`mcp_request`].
    pub fn mcp_definitions(&self, allowed: &[String], denied: &[String]) -> Vec<ToolDefinition> {
        let Some(mgr) = self.mcp_manager() else {
            return Vec::new();
        };
        let Ok(mgr) = mgr.try_read() else {
            return Vec::new();
        };
        mcp_definitions_from(&mgr, allowed, denied)
    }
}

/// What the connected MCP servers add to one request, read with the
/// manager held, as Codex waits for its MCP tool list: a busy manager (a
/// server connecting, `/mcp`) must not drop the MCP tools for one request,
/// which changes it near its start and costs the prompt cache twice. A turn
/// and a sub-agent build theirs the same way.
#[derive(Debug, Default)]
pub struct McpRequest {
    /// The servers' tools under the request's allow/deny lists.
    pub tool_defs: Vec<ToolDefinition>,
    /// Those the model finds through tool search rather than up front.
    pub deferred_tools: Vec<String>,
    /// The system prompt's `# MCP Server Instructions` section; empty when
    /// no server sent any ([`crate::prompt::render_mcp_instructions_section`]).
    pub instructions: String,
    /// The system prompt's note on the tools found through tool search;
    /// empty when none is deferred.
    pub deferred_note: String,
    /// The model finds MCP tools through tool search, so nothing a server
    /// brings is sent up front and the two sections above can stay as a
    /// context window began with them ([`crate::context_notes`]).
    pub searches: bool,
}

/// [`McpRequest`] for `config`'s model, with `denied` as its deny list. A
/// Claude model with tool search finds MCP tools on demand, as Codex's
/// models find theirs; any other gets them all up front.
pub async fn mcp_request(
    mgr: Option<&Arc<tokio::sync::RwLock<crate::mcp::McpManager>>>,
    config: &crate::config::KodaConfig,
    denied: &[String],
) -> McpRequest {
    let Some(mgr) = mgr else {
        return McpRequest::default();
    };
    let mgr = mgr.read().await;
    let searches = config.provider_type == crate::config::ProviderType::Anthropic
        && crate::providers::model_effort::takes_tool_search(&config.model);
    // With a server configured, the resource tools are deferred too. Sent
    // up front they joined the tool list with the first server, and the
    // search tool appeared only once a server had connected; either way a
    // server connecting mid-thread changed the start of the request and
    // lost the prompt cache for the conversation. Deferred, they keep the
    // search tool in the list from the first turn, and a server that
    // connects later only adds deferred tools, which the API keeps out of
    // the cached prefix.
    let tool_defs = mcp_definitions_from(&mgr, &config.allowed_tools, denied);
    let mut deferred_tools = if searches && mgr.has_servers() {
        let mut names = mgr.deferrable_tool_names();
        names.extend(
            crate::mcp::resource_tools::definitions()
                .into_iter()
                .map(|tool| tool.name),
        );
        names
    } else {
        Vec::new()
    };
    deferred_tools.retain(|name| crate::tool_dispatch::is_offered(name, &tool_defs));
    // The prompt tells the agent only about servers whose tools its lists
    // leave it. In Codex a server's instructions describe its tools'
    // namespace, so they go when its tools do.
    let reads_resources = tool_defs
        .iter()
        .any(|tool| crate::mcp::resource_tools::is_resource_tool(&tool.name));
    let deferred_note = if deferred_tools.is_empty() {
        String::new()
    } else {
        let mut servers = mgr.deferrable_servers();
        servers.retain(|server| has_tool_of(server, &tool_defs));
        crate::prompt::render_deferred_tools_section(&servers, reads_resources)
    };
    let mut instructions = mgr.server_instructions();
    let all = mgr.all_tool_definitions();
    instructions.retain(|(server, _)| {
        // One with no tools at all has only its resources to tell of.
        has_tool_of(server, &tool_defs) || (reads_resources && !has_tool_of(server, &all))
    });
    McpRequest {
        tool_defs,
        deferred_tools,
        instructions: crate::prompt::render_mcp_instructions_section(&instructions),
        deferred_note,
        searches,
    }
}

/// Whether one of `tools` is the MCP server `server`'s.
fn has_tool_of(server: &str, tools: &[ToolDefinition]) -> bool {
    tools
        .iter()
        .any(|tool| crate::mcp::is_tool_of(&tool.name, server))
}

/// Whether an agent's lists have the tool `name`: not in `denied`, and named
/// in `allowed` if there is an allowlist. A tool in both is removed, as in
/// Claude Code, which applies `disallowedTools` first and resolves `tools`
/// against what is left. The entries are read as Claude Code (2.1.346) reads
/// its own ([`entry_names`], [`entry_allows`], [`entry_denies`]).
pub(crate) fn lists_have(name: &str, allowed: &[String], denied: &[String]) -> bool {
    !denied.iter().any(|entry| entry_denies(entry, name))
        && (allowed.is_empty() || allowed.iter().any(|entry| entry_allows(entry, name)))
}

/// Whether an entry of an agent's lists names the tool `name`. A specifier
/// doesn't narrow it: the lists give and take whole tools. An MCP tool also
/// goes by the name Claude Code and Codex give it (`mcp__github__get_issue`
/// for `github__get_issue`), and all of a server's by `github__*`,
/// `mcp__github__*` or `mcp__github`.
pub(crate) fn entry_names(entry: &str, name: &str) -> bool {
    let entry = without_specifier(entry);
    if entry == name {
        return true;
    }
    if !crate::mcp::is_mcp_tool_name(name) {
        return false;
    }
    let prefixed = entry.strip_prefix("mcp__");
    let entry = prefixed.unwrap_or(entry);
    // Or by the server's own name for it, where the model has another.
    crate::mcp::name_for_model(entry) == name
        || entry
            .strip_suffix("__*")
            .or(prefixed)
            .is_some_and(|server| crate::mcp::is_tool_of(name, server))
}

/// The one of `servers` whose tools an entry names, one of them or all:
/// `mcp__github`, `github__*`, `mcp__github__find`.
pub(crate) fn server_named_by(entry: &str, servers: &[String]) -> Option<String> {
    let entry = without_specifier(entry);
    let entry = entry.strip_prefix("mcp__").unwrap_or(entry);
    servers
        .iter()
        .filter(|server| {
            entry
                .strip_prefix(server.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with("__"))
        })
        .max_by_key(|server| server.len())
        .cloned()
}

/// Whether an entry of `allowed_tools` gives the tool `name`: one it names,
/// but not `InvokeAgent` for `InvokeAgent(explore)`. In Claude Code that names
/// the agents a thread may start, a limit Koda doesn't have, and the whole
/// tool would start any.
fn entry_allows(entry: &str, name: &str) -> bool {
    entry_names(entry, name) && (!starts_agents(name) || entry.trim() == name)
}

/// Whether `name` is `InvokeAgent` or its other name.
fn starts_agents(name: &str) -> bool {
    matches!(name, "InvokeAgent" | "SpawnAgent")
}

/// Whether an entry of `disallowed_tools` takes the tool `name` away: one it
/// names, every MCP server's for `mcp__*`, and a tool that would do what the
/// denied one does. `SpawnAgent` is `InvokeAgent` by another name, and
/// `Monitor` runs any command, so Claude Code's goes with `Bash` too.
fn entry_denies(entry: &str, name: &str) -> bool {
    entry_names(entry, name)
        || match without_specifier(entry) {
            "mcp__*" => crate::mcp::is_mcp_tool_name(name),
            "Bash" => name == "Monitor",
            tool => starts_agents(tool) && starts_agents(name),
        }
}

/// `Bash` for an entry such as `Bash(git push *)`; one without a specifier as
/// it is. The two tools for other threads also go by their names before
/// 0.10.0: an agent file that gives or denies them by those goes on doing so.
fn without_specifier(entry: &str) -> &str {
    let entry = entry.trim();
    let tool = entry
        .strip_suffix(')')
        .and_then(|entry| entry.split_once('('))
        .map_or(entry, |(tool, _)| tool.trim_end());
    match tool {
        "SearchSessions" => "SearchThreads",
        "ReadSession" => "ReadThread",
        tool => tool,
    }
}

/// The entries of an agent's `allowed_tools` that give a sub-agent nothing,
/// when none gives it a tool, by what is wrong with each.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct NoTools {
    /// No tool has this name.
    pub unrecognized: Vec<String>,
    /// A tool no sub-agent gets.
    pub withheld: Vec<String>,
    /// An MCP tool or server this thread doesn't have.
    pub absent: Vec<String>,
}

/// What is wrong with a sub-agent's `allowed_tools` if they leave it without a
/// tool, as Claude Code finds it before it refuses to start one. `None` if it
/// has a tool, and if only the agent's own `disallowed_tools` keep it from
/// having one, or it has no allowlist: Claude Code starts those. `withheld`
/// are the tools no sub-agent gets.
pub(crate) async fn names_no_tool(
    mgr: Option<&Arc<tokio::sync::RwLock<crate::mcp::McpManager>>>,
    config: &crate::config::KodaConfig,
    withheld: &[String],
) -> Option<NoTools> {
    if config.allowed_tools.is_empty() {
        return None;
    }
    let mut known = ToolCatalog::default_static().all_builtin_tool_names();
    if let Some(mgr) = mgr {
        let mcp = mcp_definitions_from(&*mgr.read().await, &[], &[]);
        known.extend(mcp.into_iter().map(|tool| tool.name));
    }
    let mut wrong = NoTools::default();
    for entry in &config.allowed_tools {
        let mut named: Vec<&String> = known.iter().filter(|n| entry_names(entry, n)).collect();
        let tool = without_specifier(entry);
        let group = if !named.is_empty() {
            named.retain(|name| lists_have(name, &[], &config.disallowed_tools));
            if named.is_empty() {
                continue; // the agent's own `disallowed_tools` took it
            }
            if named.iter().any(|name| !withheld.contains(name)) {
                return None;
            }
            &mut wrong.withheld
        } else if crate::mcp::resource_tools::is_resource_tool(tool)
            || (crate::mcp::is_mcp_tool_name(tool) && tool != "mcp__*")
        {
            &mut wrong.absent
        } else {
            &mut wrong.unrecognized
        };
        group.push(entry.clone());
    }
    (wrong != NoTools::default()).then_some(wrong)
}

/// Whether an entry is written as one for MCP tools is: a tool's full name,
/// all of a server's (`github__*`, `mcp__github`) or `mcp__*`. No tool of any
/// server matches a pattern such as `github__delete_*`.
fn may_name_mcp_tools(entry: &str) -> bool {
    let name = entry.strip_prefix("mcp__").unwrap_or(entry);
    let server = name.strip_suffix("__*").unwrap_or(name);
    crate::mcp::is_mcp_tool_name(entry) && (entry == "mcp__*" || !server.contains('*'))
}

/// What to tell the user when `config`'s `disallowed_tools` has entries that
/// deny nothing because no tool goes by that name, such as `bash`: the agent
/// keeps the tool its file means to take away. Claude Code warns about such a
/// deny rule too ("matches no tool · check for typos"), but not about a name
/// with `_` or `*`, which Koda does: it has no patterns but those for all of a
/// server's tools (`entry_names`). An MCP tool's full name isn't judged,
/// since its server may be missing from this thread only.
pub fn denied_names_warning(config: &crate::config::KodaConfig) -> Option<String> {
    let known = ToolCatalog::default_static().all_builtin_tool_names();
    let wrong: Vec<String> = config
        .disallowed_tools
        .iter()
        .filter(|entry| {
            let tool = without_specifier(entry);
            !known.iter().any(|name| entry_names(entry, name))
                && !crate::mcp::resource_tools::is_resource_tool(tool)
                && !may_name_mcp_tools(tool)
        })
        .map(|entry| {
            let tool = without_specifier(entry);
            let meant = crate::tool_normalize::normalize_tool_name(tool);
            match known.contains(&meant) {
                true => format!("`{entry}` (did you mean `{meant}`?)"),
                false => format!("`{entry}`"),
            }
        })
        .collect();
    (!wrong.is_empty()).then(|| {
        format!(
            "Agent '{}': disallowed_tools has entries that match no tool and deny nothing: {}. \
             Tool names are matched exactly, capitals included.",
            config.agent_name,
            wrong.join(", ")
        )
    })
}

/// `mgr`'s tool definitions, sorted by name, with the same allow/deny
/// semantics as [`ToolCatalog::get_definitions`].
pub fn mcp_definitions_from(
    mgr: &crate::mcp::McpManager,
    allowed: &[String],
    denied: &[String],
) -> Vec<ToolDefinition> {
    let mut defs = mgr.all_tool_definitions();
    // The resource tools come with any MCP server, as Codex's do.
    if mgr.has_servers() {
        defs.extend(crate::mcp::resource_tools::definitions());
    }
    defs.sort_by(|a, b| a.name.cmp(&b.name));
    defs.retain(|d| lists_have(&d.name, allowed, denied));
    defs
}

impl Default for ToolCatalog {
    /// `Default` is a one-liner over `new()` — exists only because
    /// clippy::new_without_default would otherwise nag. Construction
    /// is non-trivial (per-tool definitions walk) but observably
    /// stateless, so a `Default` impl is honest.
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    //! Catalog-only tests. Construct a `ToolCatalog` in isolation
    //! (no FS, no project root, no caps) — the whole
    //! point of this PR is that you *can*. Pre-#1265 these tests
    //! had to build a full `ToolRegistry`.
    //!
    //! These tests exercise the *invariants* of the catalog (every
    //! built-in registers, filter modes work, MCP slot is a valid
    //! lifecycle). Wiring tests that prove "every tool actually
    //! routes through dispatch" stay in their existing locations
    //! (`koda-core/tests/suite/tool_wiring_test.rs`,
    //! `tool_normalize_test.rs`) because those touch ToolRegistry.

    use super::*;

    #[test]
    fn new_registers_every_builtin_tool() {
        let catalog = ToolCatalog::new();
        let names = catalog.all_builtin_tool_names();
        // Spot-check a representative sample from each sub-module.
        // The exhaustive list lives in `tool_wiring_test.rs`; here
        // we just want to prove the aggregation walked every module.
        for expected in [
            "Read",
            "Write",
            "Edit",
            "List",
            "Grep",
            "Glob",
            "Bash",
            "InvokeAgent",
            "AskUser",
            "WrapUp",
            "WebFetch",
            "WebSearch",
            "TodoWrite",
            "ListSkills",
            "ActivateSkill",
            "RecallContext",
            "SearchThreads",
            "ReadThread",
            "ScheduleJob",
            "RequestFolderAccess",
            "ReadCalendar",
            "SearchMail",
            "ReadMail",
            "ReadMessages",
            "ListProjects",
            "StartThread",
            "MessageThread",
        ] {
            assert!(
                names.contains(&expected.to_string()),
                "missing built-in tool {expected:?} (got {names:?})"
            );
        }
    }

    #[test]
    fn every_tool_that_runs_is_offered_to_the_model() {
        // The two maps are filled separately: a tool in `tools` but not in
        // `definitions` runs when called but is never offered, as
        // WriteStdin first was.
        let catalog = ToolCatalog::new();
        for name in catalog.tools.keys() {
            assert!(
                catalog.definitions.contains_key(*name),
                "{name} runs but has no definition sent to the model"
            );
        }
    }

    #[test]
    fn all_builtin_tool_names_returns_sorted() {
        let names = ToolCatalog::new().all_builtin_tool_names();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(
            names, sorted,
            "names must be sorted for stable test snapshots"
        );
    }

    #[test]
    fn has_tool_matches_builtin_set() {
        let catalog = ToolCatalog::new();
        assert!(catalog.has_tool("Read"), "Read must be registered");
        assert!(catalog.has_tool("Bash"), "Bash must be registered");
        assert!(!catalog.has_tool("definitely_not_a_real_tool"));
    }

    #[test]
    fn get_definitions_no_filter_returns_all() {
        let catalog = ToolCatalog::new();
        let defs = catalog.get_definitions(&[], &[]);
        let names: std::collections::HashSet<_> = defs.iter().map(|d| d.name.clone()).collect();
        // Every name in the all-list must appear in the no-filter
        // get_definitions result. (The reverse holds by definition.)
        for name in catalog.all_builtin_tool_names() {
            assert!(names.contains(&name), "missing {name} in no-filter result");
        }
    }

    /// Every catalog lists its tools in the same order, sorted by name.
    /// A `HashMap` gave each process its own order, so the same request
    /// differed from run to run.
    #[test]
    fn get_definitions_order_is_the_same_in_every_catalog() {
        let names = |catalog: &ToolCatalog| -> Vec<String> {
            catalog
                .get_definitions(&[], &[])
                .into_iter()
                .map(|d| d.name)
                .collect()
        };
        let first = names(&ToolCatalog::new());
        let mut sorted = first.clone();
        sorted.sort();
        assert_eq!(first, sorted);
        for _ in 0..8 {
            assert_eq!(names(&ToolCatalog::new()), first);
        }
    }

    #[test]
    fn get_definitions_allowlist_only_returns_allowed() {
        let catalog = ToolCatalog::new();
        let defs = catalog.get_definitions(&["Read".to_string(), "Write".to_string()], &[]);
        let names: Vec<_> = defs.iter().map(|d| d.name.clone()).collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"Read".to_string()));
        assert!(names.contains(&"Write".to_string()));
    }

    /// Agent files from before 0.10.0 name the tools for other threads as
    /// they were called then: what is offered follows them.
    #[test]
    fn the_older_names_of_the_thread_tools_still_count() {
        let catalog = ToolCatalog::new();
        let offered = |allowed: &[String], denied: &[String]| -> Vec<String> {
            let defs = catalog.get_definitions(allowed, denied);
            defs.into_iter().map(|def| def.name).collect()
        };
        let older = ["SearchSessions".to_string(), "ReadSession".to_string()];
        let names = ["SearchThreads", "ReadThread"];
        assert_eq!(offered(&older, &[]), names);
        let rest = offered(&[], &older);
        assert!(rest.contains(&"Read".to_string()));
        assert!(!rest.iter().any(|name| names.contains(&name.as_str())));
    }

    #[test]
    fn get_definitions_denylist_excludes_denied() {
        let catalog = ToolCatalog::new();
        let defs = catalog.get_definitions(&[], &["Bash".to_string()]);
        let names: std::collections::HashSet<_> = defs.iter().map(|d| d.name.clone()).collect();
        assert!(!names.contains("Bash"), "Bash should be filtered out");
        assert!(names.contains("Read"), "Read should still be present");
    }

    /// The deny list comes first, and the allowlist picks from what it leaves,
    /// in its own order. One left with nothing gives no tools, not all of them.
    #[test]
    fn a_tool_in_both_lists_is_removed() {
        let names =
            |list: &[&str]| -> Vec<String> { list.iter().map(|name| name.to_string()).collect() };
        let cases: [(&[&str], &[&str], &[&str]); 3] = [
            (&["Read", "Write"], &["Write", "Edit"], &["Read"]),
            (&["Write", "Read", "Bash"], &["Read"], &["Write", "Bash"]),
            (&["Read"], &["Read"], &[]),
        ];
        let catalog = ToolCatalog::new();
        for (allowed, denied, left) in cases {
            let offered: Vec<String> = catalog
                .get_definitions(&names(allowed), &names(denied))
                .into_iter()
                .map(|d| d.name)
                .collect();
            assert_eq!(offered, left, "allowed {allowed:?}, denied {denied:?}");
        }
    }

    /// What an entry takes away or gives, as in Claude Code: the whole tool
    /// whatever its specifier, each tool once, and with a denied tool the ones
    /// that do the same.
    #[test]
    fn an_entry_stands_for_whole_tools() {
        let names =
            |list: &[&str]| -> Vec<String> { list.iter().map(|name| name.to_string()).collect() };
        let catalog = ToolCatalog::new();
        let all = catalog.all_builtin_tool_names();
        let offered = |allowed: &[&str], denied: &[&str]| -> Vec<String> {
            catalog
                .get_definitions(&names(allowed), &names(denied))
                .into_iter()
                .map(|d| d.name)
                .collect()
        };
        let denied: [(&str, &[&str]); 10] = [
            ("InvokeAgent", &["InvokeAgent", "SpawnAgent"]),
            ("SpawnAgent", &["InvokeAgent", "SpawnAgent"]),
            ("Bash", &["Bash", "Monitor"]),
            ("Bash(git push *)", &["Bash", "Monitor"]),
            (" Bash (git push *) ", &["Bash", "Monitor"]),
            ("InvokeAgent(explore)", &["InvokeAgent", "SpawnAgent"]),
            ("Monitor", &["Monitor"]),
            // Not a specifier, or no tool's name.
            ("Bash(git push", &[]),
            ("bash", &[]),
            ("*", &[]),
        ];
        for (entry, gone) in denied {
            let mut left = all.clone();
            left.retain(|name| !gone.contains(&name.as_str()));
            assert_eq!(offered(&[], &[entry]), left, "denied {entry:?}");
        }
        let allowed: [(&[&str], &[&str], &[&str]); 7] = [
            (&["Read", "Bash", "Read"], &[], &["Read", "Bash"]),
            (
                &["Bash(git *)", "Read", "Bash(ls *)", "Bash"],
                &[],
                &["Bash", "Read"],
            ),
            (&["Read", "Bash(git *)"], &["Bash(git push *)"], &["Read"]),
            (&["Read", "Monitor"], &["Bash"], &["Read"]),
            // An allowlist gives what it names and no more.
            (&["InvokeAgent", "Bash"], &[], &["InvokeAgent", "Bash"]),
            // Naming the agents it may start asks for less than the tool.
            (&["Read", "InvokeAgent(explore)"], &[], &["Read"]),
            (&["Read", "SpawnAgent(explore)"], &[], &["Read"]),
        ];
        for (allowed, denied, left) in allowed {
            assert_eq!(
                offered(allowed, denied),
                left,
                "allowed {allowed:?}, denied {denied:?}"
            );
        }
    }

    /// The forms that name MCP tools, Koda's own and Claude Code's, for the
    /// tools `docs__look_up`, `docs__find` and `mail__find`, and the built-in
    /// `Read`.
    #[test]
    fn an_entry_can_name_an_mcp_servers_tools() {
        const ALL: [&str; 4] = ["docs__look_up", "docs__find", "mail__find", "Read"];
        const DOCS: &[&str] = &["docs__look_up", "docs__find"];
        // With whether `allowed_tools` takes the form too.
        let cases: [(&str, &[&str], bool); 13] = [
            ("docs__look_up", &["docs__look_up"], true),
            ("mcp__docs__look_up", &["docs__look_up"], true),
            ("mcp__docs__look_up(x)", &["docs__look_up"], true),
            ("docs__*", DOCS, true),
            ("mcp__docs__*", DOCS, true),
            ("mcp__docs", DOCS, true),
            ("mcp__docs(x)", DOCS, true),
            // Every server's tools: only to deny them.
            (
                "mcp__*",
                &["docs__look_up", "docs__find", "mail__find"],
                false,
            ),
            ("docs", &[], true),
            ("mcp__doc", &[], true),
            ("mcp__docs__look*", &[], true),
            ("mcp__", &[], true),
            ("__*", &[], true),
        ];
        for (entry, named, allows) in cases {
            let list = [entry.to_string()];
            for name in ALL {
                let denied = !lists_have(name, &[], &list);
                assert_eq!(denied, named.contains(&name), "{entry:?} denies {name}");
                let allowed = lists_have(name, &list, &[]);
                let expected = allows && named.contains(&name);
                assert_eq!(allowed, expected, "{entry:?} allows {name}");
            }
        }
    }

    /// A tool whose name the model can't be given goes by its own in the lists,
    /// and not by another's that looks the same without its dot.
    #[test]
    fn an_entry_names_a_tool_by_its_servers_name_for_it() {
        let long = "a_server_with_a_name_so_long_that_it_is_cut";
        for (server, other) in [
            ("docs", "mail"),
            (long, "a_server_with_a_name_so_long_that_it_isnt"),
        ] {
            let name = |tool: &str| crate::mcp::name_for_model(&format!("{server}__{tool}"));
            let (dot, plain) = (
                name("files.delete_all_of_them"),
                name("files_delete_all_of_them"),
            );
            assert_ne!(dot, plain);
            for prefix in ["", "mcp__"] {
                let list = |entry: String| [format!("{prefix}{entry}")];
                let one = list(format!("{server}__files.delete_all_of_them"));
                assert!(!lists_have(&dot, &[], &one), "{one:?} denies {dot}");
                assert!(lists_have(&plain, &[], &one), "{one:?} leaves {plain}");
                assert!(lists_have(&dot, &one, &[]) && !lists_have(&plain, &one, &[]));
                for name in [&dot, &plain] {
                    let all = list(format!("{server}__*"));
                    assert!(!lists_have(name, &[], &all), "{all:?} denies {name}");
                    let others = list(format!("{other}__*"));
                    assert!(lists_have(name, &[], &others), "{others:?} leaves {name}");
                }
            }
        }
    }

    /// A sub-agent's allowlist that gives it nothing, sorted by what is wrong
    /// with each entry; `None` where the agent may start.
    #[tokio::test]
    async fn an_allowlist_that_names_no_tool_says_what_is_wrong() {
        let names =
            |list: &[&str]| -> Vec<String> { list.iter().map(|name| name.to_string()).collect() };
        // Unrecognized, withheld from sub-agents, absent from the thread.
        type Wrong = [&'static [&'static str]; 3];
        let cases: [(&[&str], &[&str], Option<Wrong>); 11] = [
            (&[], &[], None),
            (&[], &["mcp__*", "Bash"], None),
            (&["Read"], &[], None),
            (&["Grpe", "Read"], &[], None),
            (&["Bash(git *)"], &[], None),
            // The agent's own deny list took all it names.
            (&["Read"], &["Read"], None),
            (&["Bash"], &["Bash(git push *)"], None),
            (&["InvokeAgent"], &["InvokeAgent"], None),
            (
                &["Grpe", "Read", "mcp__*"],
                &["Read"],
                Some([&["Grpe", "mcp__*"], &[], &[]]),
            ),
            (
                &["InvokeAgent", "Bsah(ls)", "InvokeAgent(explore)"],
                &[],
                Some([&["Bsah(ls)"], &["InvokeAgent", "InvokeAgent(explore)"], &[]]),
            ),
            (
                &[
                    "github__*",
                    "mcp__github",
                    "github__find",
                    "ReadMcpResource",
                ],
                &[],
                Some([
                    &[],
                    &[],
                    &[
                        "github__*",
                        "mcp__github",
                        "github__find",
                        "ReadMcpResource",
                    ],
                ]),
            ),
        ];
        for (allowed, denied, wrong) in cases {
            let mut config = crate::config::KodaConfig::default_for_testing(
                crate::config::ProviderType::LMStudio,
            );
            config.allowed_tools = names(allowed);
            config.disallowed_tools = names(denied);
            let found = names_no_tool(None, &config, &names(&["InvokeAgent", "AskUser"])).await;
            let expected = wrong.map(|[unrecognized, withheld, absent]| NoTools {
                unrecognized: names(unrecognized),
                withheld: names(withheld),
                absent: names(absent),
            });
            assert_eq!(found, expected, "allowed {allowed:?}, denied {denied:?}");
        }
    }

    /// An entry of `disallowed_tools` that names no tool is said, with the
    /// tool it was probably meant for: `bash` left the agent `Bash`, without
    /// a word. One for an MCP server that isn't here may be right.
    #[test]
    fn a_denied_name_no_tool_has_is_said() {
        let warned = |denied: &[&str]| {
            let mut config = crate::config::KodaConfig::default_for_testing(
                crate::config::ProviderType::LMStudio,
            );
            config.agent_name = "reader".into();
            config.disallowed_tools = denied.iter().map(|name| name.to_string()).collect();
            denied_names_warning(&config)
        };
        for (denied, said) in [
            (&["bash"][..], "`bash` (did you mean `Bash`?)"),
            (
                &["bash(git push *)"],
                "`bash(git push *)` (did you mean `Bash`?)",
            ),
            (
                &["Read", "WRITE", "Grpe"],
                "`WRITE` (did you mean `Write`?), `Grpe`",
            ),
            (&["web_search"], "`web_search` (did you mean `WebSearch`?)"),
            // No pattern but those for all of a server's tools.
            (&["*"], "`*`"),
            (&["github__*", "github__delete_*"], "`github__delete_*`"),
            (&["mcp__*__delete_repo"], "`mcp__*__delete_repo`"),
        ] {
            let warning = warned(denied).unwrap_or_else(|| panic!("{denied:?}: no warning"));
            assert!(
                warning.starts_with("Agent 'reader': disallowed_tools has entries")
                    && warning.contains(&format!("deny nothing: {said}. ")),
                "{denied:?}: {warning}"
            );
        }
        for denied in [
            &[][..],
            &["Bash", " Edit ", "Bash(git push *)", "SpawnAgent"],
            &["mcp__*", "mcp__github", "github__*", "mcp__github__*"],
            &[
                "github__get_issue",
                "mcp__github__get_issue",
                "ReadMcpResource",
            ],
        ] {
            assert_eq!(warned(denied), None, "{denied:?}");
        }
        for (name, agent) in crate::config::KodaConfig::builtin_agents() {
            let denied: Vec<&str> = agent.disallowed_tools.iter().map(String::as_str).collect();
            assert_eq!(warned(&denied), None, "the built-in agent {name}");
        }
    }

    #[test]
    fn classify_tool_with_mcp_falls_back_for_builtins() {
        let catalog = ToolCatalog::new();
        // Built-ins flow through `Tool::classify(Value::Null)` post-#1265 PR-9.
        // We verify the wrapper preserves the legacy effect for a
        // representative sample.
        assert_eq!(catalog.classify_tool_with_mcp("Read"), ToolEffect::ReadOnly);
        assert_eq!(
            catalog.classify_tool_with_mcp("Write"),
            ToolEffect::LocalMutation
        );
    }

    #[test]
    fn classify_call_args_aware_for_bash() {
        // Showcase of the args-aware path that replaced the legacy
        // name-only `tools::classify_tool` (deleted PR-9).
        let catalog = ToolCatalog::new();
        let echo = serde_json::json!({"command": "echo hi"});
        let rm = serde_json::json!({"command": "rm -rf /tmp/foo"});
        // No command is read-only since 0.8.0: the sandbox decides what it
        // can change.
        assert_eq!(
            catalog.classify_call("Bash", &echo),
            ToolEffect::LocalMutation
        );
        assert_eq!(catalog.classify_call("Bash", &rm), ToolEffect::Destructive,);
    }

    #[test]
    fn default_static_returns_same_instance() {
        let a = ToolCatalog::default_static();
        let b = ToolCatalog::default_static();
        // Same `&'static` => same memory => `OnceLock` worked.
        assert!(std::ptr::eq(a, b));
        // And it actually has the built-ins.
        assert!(a.has_tool("Read"));
        assert!(a.has_tool("Bash"));
    }

    #[test]
    fn classify_tool_with_mcp_unknown_mcp_returns_remote_action() {
        // No MCP manager attached → MCP-named tool falls back to
        // RemoteAction (defensible "asks approval" default).
        let catalog = ToolCatalog::new();
        // `__` is the MCP qualifier separator; see `mcp::is_mcp_tool_name`.
        let effect = catalog.classify_tool_with_mcp("someserver__sometool");
        assert_eq!(effect, ToolEffect::RemoteAction);
    }

    #[test]
    fn mcp_manager_starts_empty() {
        let catalog = ToolCatalog::new();
        assert!(catalog.mcp_manager().is_none());
    }

    /// The manual's table of tools has every built-in tool, and no other.
    #[test]
    fn the_manual_lists_every_tool() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/src/tools.md");
        let page = std::fs::read_to_string(path).expect("tools.md");
        let on_page: std::collections::BTreeSet<String> = page
            .lines()
            .filter_map(|line| line.strip_prefix("| `")?.split(" |").next())
            .flat_map(|cell| cell.split('`').step_by(2).map(str::to_string))
            .filter(|name| !name.is_empty())
            .collect();
        // The three for MCP resources join when a server is connected.
        let resources = koda_mcp::resource_tools::definitions();
        let known: std::collections::BTreeSet<String> = ToolCatalog::new()
            .all_builtin_tool_names()
            .into_iter()
            .chain(resources.into_iter().map(|tool| tool.name))
            .collect();
        assert_eq!(on_page, known, "docs/src/tools.md and the built-in tools");
    }
}
