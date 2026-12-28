//! KodaThread — per-conversation state.
//!
//! Holds mutable, per-turn state: database handle, thread ID,
//! provider instance, approval mode, and cancellation token.
//! Instantiable N times for parallel sub-agents or cowork mode.
//!
//! ## Architecture
//!
//! ```text
//! KodaAgent (shared, immutable)
//!   ├─ tools, system prompt, project root
//!   └─ shared via Arc across threads
//!
//! KodaThread (per-conversation, mutable)
//!   ├─ database handle (SQLite)
//!   ├─ thread_id (UUID)
//!   ├─ provider instance
//!   ├─ trust mode (plan/auto)
//!   └─ cancellation token
//! ```
//!
//! This split allows the same agent to power multiple concurrent threads
//! (e.g., main REPL + background sub-agents) without shared mutable state.

use crate::agent::KodaAgent;
use crate::approval_flow::CommandInbox;
use crate::child_agent::{self, ChildAgentRegistry};
use crate::config::KodaConfig;
use crate::engine::{EngineCommand, EngineSink};
use crate::inference::{InferenceContext, TurnOutcome};
use crate::providers::{self, ImageData, LlmProvider};
use crate::sub_agent_cache::SubAgentCache;
use crate::trust::TrustMode;
use koda_state::db::Database;
use koda_state::thread_store::ThreadStore as _;

use anyhow::Result;
use koda_sandbox::{BuiltInProxy, BuiltInSocks5Proxy, Filter, ProxyHandle};
use parking_lot::RwLock;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// What [`KodaThread::turn_request`] gives.
struct TurnRequest {
    system_prompt: String,
    deferred_tools: Vec<String>,
    tool_defs: Vec<crate::providers::ToolDefinition>,
    /// What opens the first user message: the instruction files' block as
    /// this context window began with it ([`crate::context_notes::window`]).
    memory_context: Option<String>,
    /// What the model must be told that isn't in the request's start: the
    /// instruction files as they are now, and Plan's note.
    context_notes: crate::context_notes::Expected,
    prompt_parts: crate::context_usage::PromptParts,
}

/// Cloneable, thread-detached handle to the thread-lifetime cancel root (#1216).
///
/// Holds an `Arc<RwLock<CancellationToken>>` alias of the same root
/// owned by [`KodaThread`] — so a clone can be passed across borrow
/// boundaries (notably the TUI's `&mut self.thread` window held by a
/// pinned `run_turn` future) and still drive [`Self::interrupt`].
///
/// Two operations:
/// - [`Self::current`]: snapshot of the *current* root token. Use this
///   anywhere you'd previously called `thread.cancel.clone()`.
/// - [`Self::interrupt`]: fire-and-swap, identical semantics to
///   [`KodaThread::interrupt`].
#[derive(Clone)]
pub struct ThreadCancel {
    inner: Arc<RwLock<CancellationToken>>,
}

impl Default for ThreadCancel {
    fn default() -> Self {
        Self::new()
    }
}

impl ThreadCancel {
    /// Construct a fresh, never-cancelled root.
    ///
    /// Used by [`KodaThread::new`] for production threads and by
    /// integration tests that need to inject a known handle into a
    /// struct-literal `KodaThread` (so they can drive
    /// [`Self::interrupt`] from the test harness).
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RwLock::new(CancellationToken::new())),
        }
    }

    /// Clone of the current root. See [`KodaThread::cancel_token`].
    pub fn current(&self) -> CancellationToken {
        self.inner.read().clone()
    }

    /// Fire current root + swap in a fresh one. See [`KodaThread::interrupt`].
    pub fn interrupt(&self) {
        let mut guard = self.inner.write();
        guard.cancel();
        *guard = CancellationToken::new();
    }
}

/// A single conversation thread with its own state.
///
/// Each thread has its own provider, trust mode, and cancel token.
/// Multiple threads can share the same `Arc<KodaAgent>`.
pub struct KodaThread {
    /// Unique thread identifier.
    pub id: String,
    /// Shared agent configuration (tools, system prompt).
    pub agent: Arc<KodaAgent>,
    /// Database handle for message persistence.
    pub db: Database,
    /// LLM provider for this thread.
    pub provider: Box<dyn LlmProvider>,
    /// The thread's mode (Plan / Auto), shared with its background agents,
    /// which follow it to a stricter one between their calls
    /// ([`crate::trust::FollowedMode`]). Read with [`Self::mode`], changed
    /// with [`Self::set_mode`]; `pub` only for integration tests that build
    /// a thread field by field, as [`Self::cancel`] is.
    pub mode: crate::trust::SharedTrustMode,
    /// Thread-lifetime cancellation root (#1216).
    ///
    /// Wrapped in [`RwLock`] so an `Esc`/`Ctrl+C` Gemini-style cascade
    /// can fire the current token (collapsing every per-turn child and
    /// every bg-agent child) **and** atomically swap in a fresh root
    /// before the next turn starts. Without the swap, a tokio
    /// [`CancellationToken`] stays cancelled forever once fired —
    /// every subsequent `child_token()` would be born already-cancelled
    /// and the thread would be permanently poisoned.
    ///
    /// Read via [`Self::cancel_token`] (cheap clone of current root).
    /// Fired via [`Self::interrupt`] (cascade + swap, single atomic op).
    /// Direct field access is intentionally private — every external
    /// site must go through one of those two doors so the swap
    /// invariant is impossible to violate.
    /// Thread-lifetime cancellation root (#1216).
    ///
    /// Wraps an [`Arc<RwLock<CancellationToken>>`] so an `Esc`/`Ctrl+C`
    /// Gemini-style cascade can fire the current token (collapsing
    /// every per-turn child and every bg-agent child) **and** atomically
    /// swap in a fresh root before the next turn starts. Without the
    /// swap, a tokio [`CancellationToken`] stays cancelled forever once
    /// fired — every subsequent `child_token()` would be born
    /// already-cancelled and the thread would be permanently poisoned.
    ///
    /// The `Arc` indirection lets [`Self::cancel_handle`] hand out a
    /// cloneable [`ThreadCancel`] that survives outside the
    /// `&mut self` borrow window held by long-lived futures (the TUI
    /// keeps one across `run_turn` so Esc/Ctrl+C can still call
    /// [`ThreadCancel::interrupt`] mid-turn).
    ///
    /// # Invariant (enforced by convention)
    ///
    /// Production code reads via [`Self::cancel_token`] and fires via
    /// [`Self::interrupt`] — never poke at the inner token directly.
    /// The field is `pub` only because integration tests in
    /// `koda-core/tests/` need to inject a known root via struct-
    /// literal construction; bypassing `interrupt()` in non-test code
    /// breaks the swap invariant and permanently poisons the thread.
    pub cancel: ThreadCancel,
    /// Whether the thread title has already been set (first-message guard).
    pub title_set: bool,
    /// Per-thread HTTP CONNECT proxy (Phase 3b of #934).
    ///
    /// Spawned unconditionally in [`Self::new`] with no built-in hosts, as
    /// Codex's proxy has no default domains and Claude Code's allowed
    /// domains start empty: the user's `[sandbox.network.domains]` allow
    /// or deny hosts, and any other host asks the thread's client the
    /// first time. Always-on means every Bash invocation routes through
    /// this proxy.
    ///
    /// `Option` rather than bare [`ProxyHandle`] because spawn can fail
    /// (ephemeral-port exhaustion, broken loopback, runtime shutdown).
    /// Fail-open: on spawn failure we log + continue with `None`.
    /// A broken proxy must never break a thread — the kernel sandbox
    /// remains the authoritative network boundary anyway.
    ///
    /// Held for the thread's lifetime; `Drop` aborts the proxy task
    /// and closes the listener — no manual teardown needed.
    pub proxy: Option<ProxyHandle>,

    /// Per-thread SOCKS5 proxy (Phase 3d.1 of #934). Sibling of
    /// [`Self::proxy`] for raw-TCP clients (git over ssh, gRPC) that
    /// don't honor `HTTPS_PROXY`. Same fail-open contract: spawn
    /// failure logs a warning and the field stays `None`. Uses the
    /// same hostname allowlist as the HTTP proxy by construction —
    /// see [`koda_sandbox::BuiltInSocks5Proxy`].
    pub socks5_proxy: Option<ProxyHandle>,

    /// Background sub-agent registry (#1022 B12).
    ///
    /// Lives on the thread, not on `inference_loop`, so background
    /// agents survive across turns. The previous design constructed
    /// the registry locally inside `inference_loop`; when the loop
    /// returned (final text, error, hard-stop) the `Arc` dropped and
    /// every still-pending bg task was aborted via
    /// [`tokio_util::task::AbortOnDropHandle`] — silently discarding
    /// any not-yet-completed result. With single-iteration responses
    /// (an `InvokeAgent` dispatch followed by final text in the same
    /// turn — the common shape post-#1163 since every dispatch is
    /// now spawn-and-return) this lost the bg result every time.
    ///
    /// Owning here means: bg tasks keep running between turns, and the
    /// next turn's first iteration drains anything that completed
    /// during the idle gap. Registry abort still happens at
    /// `Drop` — i.e. when the thread itself is dropped — which is
    /// what users actually mean by "stop".
    ///
    /// Wrapped in `Arc` because tool dispatch needs to hand the same
    /// registry into the recursive `execute_sub_agent` call (so
    /// nested `InvokeAgent` calls inside a spawned sub-agent register
    /// in the caller-visible slot, not a fresh per-call one).
    pub bg_agents: Arc<ChildAgentRegistry>,
    /// Git context for the system prompt, taken on the first turn and kept
    /// for the thread so the provider's prompt cache stays valid.
    pub git_snapshot: crate::git::GitSnapshot,

    /// Cross-turn sub-agent result cache (#1022 B12).
    ///
    /// Same lifetime motivation as [`Self::bg_agents`]: was previously
    /// re-created per `inference_loop` invocation, which threw away
    /// every cache entry on each turn boundary and made the cache
    /// useless for the natural "ask, follow up, ask again" flow.
    /// Living on the thread means the second turn can hit results
    /// computed in the first.
    ///
    /// Invalidation still happens on every mutating tool call via
    /// `crate::tool_dispatch::execute_one_tool` — generation bump,
    /// cached entries with stale generations are treated as misses.
    /// Cross-turn doesn't change that contract; it just extends the
    /// window in which a still-fresh entry can be reused.
    pub sub_agent_cache: SubAgentCache,
    /// What the user allowed "for this thread" at approval prompts. In
    /// memory only: a new thread, or a restart, asks again.
    pub thread_allows: crate::trust::ThreadAllows,

    /// Long-lived task that drains [`Self::bg_agents`]'s status
    /// channel and forwards every event to the user-attached
    /// [`EngineSink`] in real time.
    ///
    /// **#1321**: replaces the per-iteration `drain_status_events()`
    /// poll in `inference_loop` (and the 200ms `with_status_pump`
    /// hotfix it briefly carried). Mirrors Codex's per-child
    /// `forward_events` task in `codex-rs/core/src/codex_delegate.rs`
    /// and Claude Code's `for await` over `runAgent()` async
    /// generator. Both push events through their natural channel as
    /// they happen — no shared queue, no pump.
    ///
    /// `Option` because the receiver hasn't been taken (and the task
    /// hasn't been spawned) until the client calls
    /// [`Self::attach_event_sink`]. Headless paths and tests that
    /// never attach a sink stay on the legacy synchronous
    /// [`ChildAgentRegistry::drain_status_events`] route.
    ///
    /// `AbortOnDropHandle` so dropping the thread cleanly aborts
    /// the forwarder; if the thread outlives the sink (the channel
    /// closes from the consumer side) the forwarder exits naturally
    /// when its `recv()` returns `None`.
    ///
    /// `pub` (not `pub(crate)`) for the same reason every sibling
    /// field is: integration tests in `koda-core/tests/` construct
    /// `KodaThread` via struct literal and need to populate every
    /// field. Default is `None` (no forwarder spawned).
    pub event_forwarder: Option<tokio_util::task::AbortOnDropHandle<()>>,

    /// Messages a running turn was sent, read but not put in the conversation.
    ///
    /// Lives here, like [`Self::bg_agents`], so it survives the turn however
    /// that ends, including a future dropped after
    /// [`crate::inference::CANCEL_GRACE`]. Clients read it with
    /// [`Self::take_queued_steers`].
    pub queued_steers: Vec<crate::engine::Steer>,
    /// The last turn's request, kept as it ended with a reply, for the
    /// suggested next prompt ([`crate::prompt_suggestion`]); taken with
    /// [`Self::take_suggestion_request`].
    pub suggestion: std::sync::Mutex<Option<crate::prompt_suggestion::Request>>,
    /// Whether a turn keeps its request for a suggestion: only where a
    /// client asks for one (the server's threads a client started), and
    /// `prompt_suggestions` is on. Off by default, so the terminal UI,
    /// `koda exec` and sub-agents keep no copy of their conversation.
    pub keeps_suggestion_request: bool,
    /// A JSON Schema every turn's last reply must match, from the latest
    /// `turn/start` that gave one (`koda exec --output-schema`); a
    /// `turn/start` without one clears it.
    pub output_schema: Option<serde_json::Value>,
    /// The subfolders' instruction files already sent with a mentioned
    /// path, each sent once while the thread is open
    /// ([`Self::user_message`]).
    pub sent_folder_instructions: crate::user_input::SentFolderInstructions,
}

/// A background agent an earlier process of a thread ran until it
/// stopped, to be continued in this one
/// ([`KodaThread::continue_background_agent`]).
#[derive(Debug, Clone)]
pub struct CarriedAgent {
    /// Its id, which it keeps.
    pub id: String,
    /// Which agent it is.
    pub agent_name: String,
    /// The task it was last given.
    pub prompt: String,
    /// Its own thread, which it continues.
    pub thread: String,
    /// The mode its calls ran in when it stopped.
    pub mode: TrustMode,
}

/// Closes what is open for the turn alone, when dropped.
struct OpenForTheTurn(Option<crate::closed_folders::SharedSource>);

impl Drop for OpenForTheTurn {
    fn drop(&mut self) {
        if let Some(source) = &self.0 {
            source.opened().end_turn();
        }
    }
}

impl KodaThread {
    /// Continue background `agent` of this thread, which an earlier
    /// process ran until it stopped (a server making way for an update), in
    /// a new run on its own thread given `message`, as `SendMessage`
    /// continues a finished agent and as Claude Code carries background
    /// agents over to a thread's next process. It runs in the mode it ran
    /// in, never wider, and follows the thread's mode to a stricter one
    /// from then on, as any background agent ([`crate::trust::FollowedMode`]).
    /// Its finish reaches the model as any background agent's does. `false`
    /// when it couldn't start ([`BgAgents::carry_over`]).
    ///
    /// [`BgAgents::carry_over`]: crate::tools::bg_agents::BgAgents::carry_over
    pub fn continue_background_agent(
        &self,
        config: &KodaConfig,
        agent: &CarriedAgent,
        message: &str,
    ) -> bool {
        let agents = Arc::clone(self.agent.tools.bg_registry.agents());
        let Some(run) =
            agents.carry_over(&agent.id, &agent.agent_name, &agent.prompt, &agent.thread)
        else {
            return false;
        };
        // What a turn sets before its tools run, which the run takes from
        // the thread's tools ([`Self::run_turn_as`]).
        self.agent.tools.set_notes_vault(config.notes_vault.clone());
        self.agent
            .tools
            .set_shell_search(config.searches_through_shell());
        // The run takes what a tool call would lend it; it starts no turn
        // and says nothing through the turn's sink.
        let sink = crate::engine::sink::NullSink;
        let turn = crate::turn_context::TurnContext::new(
            &self.agent.project_root,
            config,
            &self.db,
            &self.id,
            &sink,
            self.cancel_token(),
            &self.sub_agent_cache,
            &self.bg_agents,
            // The mode it ran in, which its run takes as its own
            // (`spawn_run`), clamped again to its declared trust; the
            // thread's mode, if stricter, applies at each call.
            agent.mode,
            &self.agent.tools,
            &self.thread_allows,
        );
        let tx = crate::turn_context::ToolExecutionContext::new(&turn, None);
        crate::sub_agent_dispatch::continue_run(&tx, &agents, run, &agent.agent_name, message);
        true
    }

    /// Create a new thread from an agent, config, and database.
    pub async fn new(
        id: String,
        agent: Arc<KodaAgent>,
        db: Database,
        config: &KodaConfig,
        mode: TrustMode,
    ) -> Self {
        let provider = providers::create_provider(&config.provider_settings());
        // Wire db+thread into ToolRegistry for RecallContext
        agent.tools.set_thread(Arc::new(db.clone()), id.clone());

        // Each thread has its own MCP manager (#959), as each Codex thread
        // has its own MCP runtime. Its servers start when the host opens the
        // thread ([`Self::start_mcp`]), in the background.
        agent
            .tools
            .set_mcp_manager(Arc::new(tokio::sync::RwLock::new(
                crate::mcp::McpManager::new(),
            )));

        // Spawn the per-thread HTTP CONNECT proxy. No host is on its list
        // unless the user's config puts it there, as in Codex and Claude
        // Code. Fail-open: on spawn failure, log + run unfiltered.
        // An unlisted host asks the thread's client, for the command that
        // reached for it (`crate::network_approval`), as Codex's managed
        // proxy asks.
        // The user's `[sandbox.network.domains]` go over the list; a bad
        // pattern leaves them all out (the config warning names it).
        let (allowed, denied) = config.network_domains.clone();
        let filter = match Filter::default().with_domains(&allowed, &denied) {
            Ok(filter) => filter,
            Err(e) => {
                tracing::warn!("[sandbox.network.domains] left out: {e:#}");
                Filter::default()
            }
        }
        .with_asker(agent.tools.network_approvals())
        // `[sandbox] allow_local_binding` lets the proxy reach loopback and
        // private addresses too, as Codex's lets its proxy.
        .with_local_binding(config.allow_local_binding);
        let proxy = match BuiltInProxy::new(filter.clone()).spawn().await {
            Ok(handle) => {
                agent.tools.set_proxy_port(Some(handle.port));
                tracing::debug!(
                    "thread {id} egress proxy listening on 127.0.0.1:{}",
                    handle.port
                );
                Some(handle)
            }
            Err(e) => {
                tracing::warn!(error = %e, "egress proxy spawn failed; running unfiltered");
                None
            }
        };

        // 3d.2: spin up the SOCKS5 sibling using the same allowlist.
        // Same fail-open contract as the HTTP proxy — raw-TCP clients
        // will fall through to whatever they'd do without ALL_PROXY
        // (i.e. dial direct, get caught by kernel-enforced egress where
        // present, or actually escape on platforms where it isn't).
        let socks5_proxy = match BuiltInSocks5Proxy::new(filter).spawn().await {
            Ok(handle) => {
                agent.tools.set_socks5_port(Some(handle.port));
                tracing::debug!(
                    "thread {id} socks5 proxy listening on 127.0.0.1:{}",
                    handle.port
                );
                Some(handle)
            }
            Err(e) => {
                tracing::warn!(error = %e, "socks5 proxy spawn failed; raw-TCP clients unfiltered");
                None
            }
        };

        let bg_agents = child_agent::new_shared();
        let mode = crate::trust::new_shared_trust(mode);
        agent
            .tools
            .bg_registry
            .agents()
            .follow_thread_mode(mode.clone());

        Self {
            id,
            agent,
            db,
            provider,
            mode,
            cancel: ThreadCancel::new(),
            title_set: false,
            proxy,
            socks5_proxy,
            // #1022 B12: registry + cache live on the thread so bg
            // agents survive across turns and the cache yields
            // cross-turn hits.
            bg_agents,
            git_snapshot: crate::git::GitSnapshot::new(config.commit_attribution),
            sub_agent_cache: SubAgentCache::new(),
            thread_allows: Default::default(),
            // No forwarder yet; clients (the TUI) call
            // `attach_event_sink` to spawn it. Headless paths leave
            // it `None` and rely on the legacy synchronous drain.
            event_forwarder: None,
            queued_steers: Vec::new(),
            suggestion: Default::default(),
            keeps_suggestion_request: false,
            output_schema: None,
            sent_folder_instructions: Default::default(),
        }
    }

    /// The thread's mode: what its next turn runs in.
    pub fn mode(&self) -> TrustMode {
        crate::trust::read_trust(&self.mode)
    }

    /// Change the thread's mode. A turn running now keeps the mode it
    /// started in; the thread's background agents run their next call in
    /// it if it is stricter than their own ([`crate::trust::FollowedMode`]).
    pub fn set_mode(&self, mode: TrustMode) {
        crate::trust::set_trust(&self.mode, mode);
    }

    /// Wire the registry's status-event channel into a long-lived
    /// forwarder task that emits each event to `sink` the moment it
    /// lands.
    ///
    /// **Idempotent across the registry's lifetime**: the receiver
    /// is moved out of the registry exactly once via
    /// [`ChildAgentRegistry::take_event_receiver`], so calling this
    /// twice is a no-op (returns `false` on the second call without
    /// spawning anything). Production wires it once at TUI
    /// startup and forgets about it.
    ///
    /// Returns `true` if the forwarder was spawned, `false` if the
    /// registry's receiver had already been taken (a previous call,
    /// or a foreign owner) — callers can use the bool to log a
    /// warning if double-attach is suspicious for their context.
    ///
    /// **Lifetime**: the spawned task lives as long as `self` lives;
    /// the `AbortOnDropHandle` in [`Self::event_forwarder`] aborts
    /// it on thread drop. If the consumer side of `sink` closes
    /// (the TUI exits) the forwarder exits naturally
    /// when its `recv()` next yields — the channel side stays
    /// healthy and any future re-attach reuses it.
    ///
    /// See module docs on [`crate::child_agent::ChildAgentRegistry`]
    /// for the design rationale (mirrors Codex's `forward_events`).
    pub fn attach_event_sink(&mut self, sink: Arc<dyn crate::engine::EngineSink>) -> bool {
        let Some(mut rx) = self.bg_agents.take_event_receiver() else {
            tracing::debug!(
                target: "koda_core::diag::child_activity",
                stage = "attach_event_sink",
                "event_receiver already taken \u{2014} forwarder NOT spawned"
            );
            return false;
        };
        tracing::debug!(
            target: "koda_core::diag::child_activity",
            stage = "attach_event_sink",
            "forwarder task spawned"
        );
        let handle = tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                if let crate::engine::EngineEvent::ChildAgentActivity { task_id, .. } = &event {
                    tracing::debug!(
                        target: "koda_core::diag::child_activity",
                        stage = "forwarder_task",
                        task_id = task_id,
                        "forwarding ChildAgentActivity to sink.emit"
                    );
                }
                sink.emit(event);
            }
            tracing::debug!(
                target: "koda_core::diag::child_activity",
                stage = "forwarder_task",
                "forwarder loop exited (channel closed)"
            );
        });
        self.event_forwarder = Some(tokio_util::task::AbortOnDropHandle::new(handle));
        true
    }

    /// Run one inference turn: prompt → streaming → tool execution → response.
    ///
    /// Emits `TurnStart` and `TurnEnd` lifecycle events. The loop-cap prompt is handled via `EngineEvent::LoopCapReached` / `EngineCommand::LoopDecision`
    /// through the `cmd_rx` channel.
    ///
    /// Returns a clone of the **current** thread-lifetime cancel token (#1216).
    ///
    /// Use this anywhere the legacy `self.cancel.clone()` was reached for.
    /// Hides the [`RwLock`] indirection from callers and keeps the
    /// swap-on-interrupt invariant invisible at call sites.
    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.current()
    }

    /// Cloneable handle to the cancel root for cross-borrow use (#1216).
    ///
    /// Returns a [`ThreadCancel`] backed by the same `Arc` as the
    /// thread's own field. The TUI clones this *before* the
    /// `run_turn` future borrows `&mut self.thread`, so the
    /// Esc/Ctrl+C key handler can still call
    /// [`ThreadCancel::interrupt`] mid-turn without the borrow
    /// checker getting in the way.
    pub fn cancel_handle(&self) -> ThreadCancel {
        self.cancel.clone()
    }

    /// The thread's MCP manager.
    pub fn mcp(&self) -> Option<crate::mcp::manager::SharedMcpManager> {
        self.agent.tools.mcp_manager()
    }

    /// Start `servers` in the background, telling `on_status` as each one's
    /// startup changes, and wait for the required ones, as Codex's thread
    /// start does. An error names each required server that failed.
    pub async fn start_mcp(
        &self,
        servers: std::collections::HashMap<String, crate::mcp::McpServerConfig>,
        on_status: Option<crate::mcp::manager::McpStatusFn>,
    ) -> Result<()> {
        use crate::mcp::McpManager;
        let Some(mgr) = self.mcp() else {
            return Ok(());
        };
        mgr.write()
            .await
            .set_folder(self.agent.project_root.to_path_buf());
        if let Some(on_status) = on_status {
            mgr.write().await.set_status_fn(on_status);
        }
        McpManager::start_all(&mgr, servers).await;
        let failed = McpManager::required_failures(&mgr).await;
        if !failed.is_empty() {
            anyhow::bail!(
                "a required MCP server failed to start: {}",
                failed.join("; ")
            );
        }
        Ok(())
    }

    /// Cascade-cancel everything in this thread and arm a fresh root (#1216).
    ///
    /// Fires the *current* root token — which propagates to every
    /// outstanding child: the live per-turn token (#1208), every bg
    /// agent's per-task token (#1200), nested bg agents, anything
    /// downstream that derived via [`CancellationToken::child_token`]
    /// off of [`Self::cancel_token`]. Then atomically swaps in a
    /// brand-new root so the *next* `run_turn` (and any bg agent it
    /// later spawns) starts from a clean, un-fired token.
    ///
    /// This is the Gemini-style cascade primitive: one call kills the
    /// whole tree, and the thread remains usable for follow-up turns.
    /// See issue #1216 for the design discussion vs Codex (per-thread)
    /// and Claude Code (explicit two-tier) alternatives.
    pub fn interrupt(&self) {
        self.cancel.interrupt();
    }

    /// # Per-turn cancellation (#1208)
    ///
    /// `turn_cancel` lets callers (notably the TUI) wire Ctrl+C / Esc to a
    /// **per-turn** child token that, when fired, stops the inference loop
    /// without cancelling the thread-lifetime `self.cancel` (which bg agents
    /// derive from — see #1200 for why thread.cancel must stay stable across
    /// turns). When `None`, the inference loop falls back to `self.cancel`,
    /// which preserves the pre-#1208 behaviour every test and the
    /// headless driver already rely on.
    pub async fn run_turn(
        &mut self,
        config: &KodaConfig,
        pending_images: Option<Vec<ImageData>>,
        sink: &dyn EngineSink,
        cmd_rx: &mut mpsc::Receiver<EngineCommand>,
        turn_cancel: Option<CancellationToken>,
    ) -> Result<()> {
        let turn_id = uuid::Uuid::new_v4().to_string();
        self.run_turn_as(turn_id, config, pending_images, sink, cmd_rx, turn_cancel)
            .await
    }

    /// What a turn's requests are built from, as things stand: the system
    /// prompt with the MCP servers' sections, the tools, and the memory
    /// block. Per turn, not cached: MCP servers connect after the agent is
    /// built and `/mcp` can change them mid-thread, and an edit to an
    /// instruction file reaches the next turn. What a context window began
    /// with stays at the request's start, and a change since is a note
    /// ([`crate::context_notes`]); `begins_turn` is a turn about to run,
    /// which is what starts a window.
    async fn turn_request(&self, config: &KodaConfig, begins_turn: bool) -> TurnRequest {
        let mut mcp = crate::tools::catalog::mcp_request(
            self.agent.tools.mcp_manager().as_ref(),
            config,
            &config.disallowed_tools,
        )
        .await;
        // Where the model finds MCP tools through tool search, the system
        // prompt keeps the MCP sections this context window began with, and
        // a server that connects or goes away is said in a note: nothing a
        // server brings is sent up front there, so the start of the request
        // stays as it was. Elsewhere a server's tools join the tool list,
        // which changes the request's start whatever the sections do.
        let mcp_sections = if mcp.searches {
            let now = format!("{}{}", mcp.instructions, mcp.deferred_note);
            let current = serde_json::json!([mcp.instructions, mcp.deferred_note]).to_string();
            let kept = crate::context_notes::window(
                &self.db,
                &self.id,
                crate::context_notes::MCP_WINDOW,
                Some(&current),
                begins_turn,
            )
            .await
            .and_then(|kept| serde_json::from_str::<(String, String)>(&kept).ok());
            if let Some((instructions, deferred_note)) = kept {
                mcp.instructions = instructions;
                mcp.deferred_note = deferred_note;
            }
            Some(crate::context_notes::McpSections {
                window: format!("{}{}", mcp.instructions, mcp.deferred_note),
                current: now,
            })
        } else {
            None
        };
        let mut parts = crate::context_usage::PromptParts {
            mcp_instructions: mcp.instructions,
            deferred_note: mcp.deferred_note,
            ..Default::default()
        };
        let deferred_tools = mcp.deferred_tools;
        let base_prompt = self.agent.system_prompt_for_model(&config.model);
        let system_prompt = format!(
            "{base_prompt}{}{}",
            parts.mcp_instructions, parts.deferred_note
        );
        let mut tool_defs = self.agent.turn_tool_defs(config, mcp.tool_defs);
        // `memory::load_in` re-reads only files whose mtime or size changed.
        // The global file is in the thread's folder (`koda_home`), as the
        // agent's startup copy was read.
        let koda_home = config.koda_home.as_deref();
        // Without those in a folder that is closed to the thread; none at all
        // when that can't be told.
        let closed = self.agent.tools.closed_folders().await;
        // Only where there is something to ask for.
        let can_be_asked = |closed: &crate::closed_folders::Closed| closed.can_be_asked();
        if !matches!(&closed, Ok(Some(closed)) if can_be_asked(closed)) {
            tool_defs.retain(|tool| tool.name != crate::tools::folder_request::NAME);
        }
        let on = match self.agent.tools.mac_apps() {
            Some(apps) => apps
                .readable(crate::mac_apps::place(config))
                .await
                .unwrap_or_default(),
            None => Default::default(),
        };
        if on
            .scope(koda_protocol::mac_apps::MacApp::Calendar)
            .is_none()
        {
            tool_defs.retain(|tool| tool.name != crate::tools::calendar::NAME);
        }
        let open = |path: &std::path::Path| {
            closed
                .as_ref()
                .is_ok_and(|closed| crate::closed_folders::opens(closed)(path))
        };
        let memory = match crate::memory::load_open(&self.agent.project_root, koda_home, &open) {
            Ok(memory) => memory,
            Err(e) if matches!(closed, Ok(None)) => {
                tracing::warn!("Couldn't reload project memory, using the startup copy: {e:#}");
                self.agent.semantic_memory.clone()
            }
            Err(_) => Default::default(),
        };
        parts.memory_files = crate::memory::loaded_files_in(&self.agent.project_root, koda_home)
            .into_iter()
            .filter(|(path, _)| open(path))
            .map(|(path, chars)| (path.display().to_string(), chars))
            .collect();
        // The instructions' block and the notes vault's. The first user
        // message keeps the one this context window began with, so an edit
        // to a file doesn't change the start of the request; the edit is
        // appended as a note instead.
        let current =
            crate::prompt::memory_context_with_vault(&memory, config.notes_vault.as_deref());
        let window = crate::context_notes::window(
            &self.db,
            &self.id,
            crate::context_notes::INSTRUCTIONS_WINDOW,
            current.as_deref(),
            begins_turn,
        )
        .await;
        TurnRequest {
            system_prompt,
            deferred_tools,
            tool_defs,
            // As the request carries it; the turn's record hashes exactly this.
            memory_context: window.clone(),
            context_notes: crate::context_notes::Expected {
                plan_note: self.agent.plan_note(self.mode()).map(str::to_string),
                window,
                current,
                mcp: mcp_sections,
            },
            prompt_parts: parts,
        }
    }

    /// What fills the context window, by category: the request the next
    /// turn would send, measured now (`thread/context/read`).
    pub async fn context_breakdown(
        &self,
        config: &KodaConfig,
    ) -> Result<koda_protocol::context::ContextBreakdown> {
        let request = self.turn_request(config, false).await;
        let git_line = self
            .git_snapshot
            .open_line(&self.agent.project_root, &self.agent.tools)
            .await;
        let system_prompt = format!("{}{git_line}", request.system_prompt);
        let history = self.db.load_context(&self.id).await?;
        let system = providers::ChatMessage::text("system", &system_prompt);
        let mut messages =
            crate::inference_helpers::assemble_messages(&system, &history, &config.model);
        let memory_context = request.memory_context.as_deref();
        crate::inference_helpers::prepend_project_memory(&mut messages, memory_context);
        crate::inference_helpers::fit_media(&mut messages, &config.input_modalities());
        Ok(crate::context_usage::measure(
            &crate::context_usage::Request {
                system_prompt: &system_prompt,
                parts: &request.prompt_parts,
                tool_defs: &request.tool_defs,
                deferred_tools: &request.deferred_tools,
                memory_context,
                messages: messages.get(1..).unwrap_or_default(),
                context_window: config.max_context_tokens,
                auto_compact_limit: config.auto_compact_token_limit,
            },
        ))
    }

    /// [`Self::run_turn`] with the caller's turn id, for a host that names
    /// the turn before it starts (`turn/start` answers with it).
    #[tracing::instrument(name = "turn", skip_all, fields(thread_id = %self.id, turn_id = %turn_id))]
    pub async fn run_turn_as(
        &mut self,
        turn_id: String,
        config: &KodaConfig,
        pending_images: Option<Vec<ImageData>>,
        sink: &dyn EngineSink,
        cmd_rx: &mut mpsc::Receiver<EngineCommand>,
        turn_cancel: Option<CancellationToken>,
    ) -> Result<()> {
        sink.emit(crate::engine::EngineEvent::TurnStart {
            turn_id: turn_id.clone(),
        });
        // What the user opens for a turn closes with it, however it ends.
        let _open_for_the_turn = OpenForTheTurn(self.agent.tools.folder_access());
        // "Run the reviewer again, I fixed it" is a new question: what a
        // sub-agent answered before this turn may be about files as they were.
        self.sub_agent_cache.invalidate();
        // Read returns images and PDFs only to a model that takes them.
        let takes = config.input_modalities();
        self.agent
            .tools
            .set_takes_images(takes.contains(&koda_config::InputModality::Image));
        self.agent
            .tools
            .set_takes_pdfs(takes.contains(&koda_config::InputModality::Pdf));
        self.agent
            .tools
            .set_shell_search(config.searches_through_shell());
        self.agent.tools.set_notes_vault(config.notes_vault.clone());
        let started = std::time::Instant::now();
        let meter = crate::engine::sink::TurnMeter::with_budget(sink, config.turn_token_budget);
        let sink: &dyn EngineSink = &meter;

        // Compose the per-turn system prompt: static `agent.system_prompt`
        // plus a dynamically-rendered MCP server-instructions section. We
        // do this per-turn (not at agent build time) because MCP servers
        // attach inside `KodaThread::new`, AFTER the static prompt is
        // built and the agent is wrapped in `Arc`. Composing here picks up
        // both the initial-connect case and any mid-thread `/mcp add`
        // hot-reloads automatically (#922).
        // The turn's tools include every server's: wait for those still
        // starting, as Codex's tool listing does. Each startup has its own
        // time limit; stopping the turn stops the wait.
        if let Some(mgr) = self.mcp() {
            let stop = turn_cancel.clone().unwrap_or_else(|| self.cancel_token());
            tokio::select! {
                () = crate::mcp::McpManager::wait_for_startup(&mgr, None) => {}
                () = stop.cancelled() => {}
            }
        }
        let TurnRequest {
            system_prompt,
            deferred_tools,
            tool_defs,
            memory_context,
            context_notes,
            prompt_parts,
        } = self.turn_request(config, true).await;

        // #1216: snapshot the effective cancel token *before* handing
        // it to the inference loop. After the loop finishes we need to
        // know "did the cancellation that drove this turn happen?" —
        // but `self.cancel_token()` post-turn returns a *fresh* token
        // if [`Self::interrupt`] fired during the turn (the swap is
        // the whole point of #1216). Without snapshotting, every
        // interrupt-driven cancellation would be misreported as
        // `TurnEnd::Complete`. Caller-supplied per-turn tokens (#1208)
        // don't have this problem (they're not swapped) but we capture
        // uniformly for symmetry.
        let effective_cancel = turn_cancel.clone().unwrap_or_else(|| self.cancel_token());
        // What this turn runs with, stored before it starts, as Codex
        // records a `TurnContextItem` per user turn.
        crate::turn_context::context_item(
            &turn_id,
            config,
            self.mode(),
            &self.agent.project_root,
            &tool_defs,
            Some(&system_prompt),
            Some(memory_context.as_deref().unwrap_or_default()),
        )
        .store(&self.db, &self.id)
        .await;
        // An earlier turn's request is no ground for a suggestion after this one.
        self.take_suggestion_request();
        let result = crate::inference::inference_loop_outcome(InferenceContext {
            project_root: &self.agent.project_root,
            config,
            db: &self.db,
            thread_id: &self.id,
            system_prompt: &system_prompt,
            memory_context: memory_context.as_deref(),
            context_notes: Some(&context_notes),
            provider: self.provider.as_ref(),
            tools: &self.agent.tools,
            tool_defs: &tool_defs,
            deferred_tools: &deferred_tools,
            prompt_parts: Some(&prompt_parts),
            pending_images,
            mode: self.mode(),
            follows: None,
            sink,
            // #1208: prefer the caller-supplied per-turn cancel so the TUI
            // can stop *just this turn* with Ctrl+C without nuking the
            // thread-lifetime token bg agents share. Headless and
            // tests pass `None` and keep the legacy thread-token behaviour.
            cancel: effective_cancel.clone(),
            cmd_rx,
            queued_steers: &mut self.queued_steers,
            sent_folder_instructions: &self.sent_folder_instructions,
            git_snapshot: &self.git_snapshot,
            bg_agents: &self.bg_agents,
            sub_agent_cache: &self.sub_agent_cache,
            thread_allows: &self.thread_allows,
            output_schema: self.output_schema.as_ref(),
            caller_spawner: None,
            suggestion: (config.prompt_suggestions && self.keeps_suggestion_request)
                .then_some(&self.suggestion),
        })
        .await;

        // An early stop on a warning is `Ok` for the caller (the TUI has
        // already shown the warning and keeps going) but not a completed
        // turn, so `TurnEnd` says `Error` for headless and other clients.
        let reason = match &result {
            Ok(TurnOutcome::Aborted(message)) => crate::engine::event::TurnEndReason::Error {
                message: message.clone(),
            },
            Ok(TurnOutcome::Abandoned) => crate::engine::event::TurnEndReason::Cancelled,
            Ok(TurnOutcome::Declined { message, category }) => {
                crate::engine::event::TurnEndReason::Declined {
                    message: message.clone(),
                    category: category.clone(),
                }
            }
            Ok(TurnOutcome::BudgetSpent(message)) => {
                crate::engine::event::TurnEndReason::BudgetSpent {
                    message: message.clone(),
                }
            }
            Ok(TurnOutcome::Finished { .. }) if effective_cancel.is_cancelled() => {
                crate::engine::event::TurnEndReason::Cancelled
            }
            Ok(TurnOutcome::Finished { .. }) => crate::engine::event::TurnEndReason::Complete,
            // The whole chain, as the log has it: "LLM inference failed"
            // alone doesn't say that the key was rejected or the server
            // refused the connection.
            Err(e) => crate::engine::event::TurnEndReason::Error {
                message: format!("{e:#}"),
            },
        };
        sink.emit(crate::engine::EngineEvent::TurnSummary {
            turn_id: turn_id.clone(),
            usage: meter.usage(),
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
        sink.emit(crate::engine::EngineEvent::TurnEnd { turn_id, reason });

        // The turn is closed, but it stopped on a dropped future and not on
        // its own, so a caller must not read this as a clean cancel.
        match result? {
            TurnOutcome::Abandoned => anyhow::bail!(
                "the turn did not stop within {}s of being cancelled",
                crate::inference::CANCEL_GRACE.as_secs()
            ),
            TurnOutcome::Finished { .. }
            | TurnOutcome::Aborted(_)
            | TurnOutcome::Declined { .. }
            | TurnOutcome::BudgetSpent(_) => Ok(()),
        }
    }

    /// Compact the thread as a turn of its own, as Codex's `CompactTask`
    /// runs: `TurnStart`, a `manual` compaction, `TurnEnd`. A compaction
    /// that fails ends the turn with its error; one that had nothing to do
    /// completes it. `turn_cancel` stops it, leaving the history as it was.
    #[tracing::instrument(name = "turn", skip_all, fields(thread_id = %self.id, turn_id = %turn_id))]
    pub async fn compact_as(
        &mut self,
        turn_id: String,
        config: &KodaConfig,
        sink: &dyn EngineSink,
        turn_cancel: Option<CancellationToken>,
    ) -> Result<()> {
        use crate::engine::event::{CompactionTrigger, TurnEndReason};
        use crate::inference::CompactOutcome;

        sink.emit(crate::engine::EngineEvent::TurnStart {
            turn_id: turn_id.clone(),
        });
        let started = std::time::Instant::now();
        let meter = crate::engine::sink::TurnMeter::new(sink);
        let cancel = turn_cancel.unwrap_or_else(|| self.cancel_token());
        // The summary is asked for after the request the next turn would
        // send, so it reuses the conversation's prompt cache, as the
        // automatic compactions do. A compaction turn records that context
        // too, as Codex's does.
        let request = self.turn_request(config, false).await;
        let git_line = self
            .git_snapshot
            .open_line(&self.agent.project_root, &self.agent.tools)
            .await;
        let system =
            providers::ChatMessage::text("system", &format!("{}{git_line}", request.system_prompt));
        crate::turn_context::context_item(
            &turn_id,
            config,
            self.mode(),
            &self.agent.project_root,
            &request.tool_defs,
            Some(&request.system_prompt),
            Some(request.memory_context.as_deref().unwrap_or_default()),
        )
        .store(&self.db, &self.id)
        .await;
        let messages = match self.db.load_context(&self.id).await {
            Ok(history) => Some(crate::inference_helpers::request_messages(
                &system,
                &history,
                request.memory_context.as_deref(),
                config,
            )),
            // The text path still works without the history here.
            Err(e) => {
                tracing::warn!("Couldn't load the history for /compact's request: {e:#}");
                None
            }
        };
        let conversation =
            messages
                .as_deref()
                .map(|messages| crate::compact::ConversationRequest {
                    messages,
                    tool_defs: &request.tool_defs,
                });
        // With the settings the next turn's calls go with: the MCP tools a
        // model with tool search finds on demand stay deferred, as in the
        // conversation the summary reuses.
        let settings = crate::config::ModelSettings {
            deferred_tools: request.deferred_tools.clone(),
            ..config.model_settings.clone()
        };
        let outcome = crate::inference::compact_now(
            &self.db,
            &self.id,
            &settings,
            config.max_context_tokens,
            self.provider.as_ref(),
            &meter,
            CompactionTrigger::Manual,
            None,
            &cancel,
            conversation,
        )
        .await;
        let reason = match outcome {
            CompactOutcome::Done => TurnEndReason::Complete,
            CompactOutcome::Cancelled => TurnEndReason::Cancelled,
            CompactOutcome::Failed(message) => TurnEndReason::Error { message },
        };
        meter.emit(crate::engine::EngineEvent::TurnSummary {
            turn_id: turn_id.clone(),
            usage: meter.usage(),
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
        meter.emit(crate::engine::EngineEvent::TurnEnd { turn_id, reason });
        Ok(())
    }

    /// Review `target` as a turn of its own (`review/start`), as Codex's
    /// review task runs on the thread's turn ([`crate::review`]): say what
    /// is reviewed, run the reviewer on `reviewer` (the thread's config on
    /// the review model; the rubric, Plan and the tools it lacks are added
    /// here), then record the review in the history and send it as the
    /// turn's answer. Stopped with `turn_cancel`, it records that the review
    /// was interrupted, as Codex's does when its review task is aborted.
    #[tracing::instrument(name = "turn", skip_all, fields(thread_id = %self.id, turn_id = %turn_id))]
    pub async fn review_as(
        &mut self,
        turn_id: String,
        config: &KodaConfig,
        reviewer: KodaConfig,
        target: koda_protocol::review::ReviewTarget,
        sink: &dyn EngineSink,
        turn_cancel: Option<CancellationToken>,
    ) -> Result<()> {
        use crate::engine::EngineEvent;
        use crate::engine::event::TurnEndReason;

        sink.emit(EngineEvent::TurnStart {
            turn_id: turn_id.clone(),
        });
        let started = std::time::Instant::now();
        let meter = crate::engine::sink::TurnMeter::with_budget(sink, config.turn_token_budget);
        let cancel = turn_cancel.unwrap_or_else(|| self.cancel_token());
        let entered = uuid::Uuid::new_v4().to_string();
        meter.emit(EngineEvent::ReviewEntered {
            id: entered.clone(),
            review: target.hint(),
        });
        let prompt = crate::review::review_prompt(&target, &self.agent.project_root).await;
        let reviewer_sink = crate::review::ReviewerSink::new(&meter, entered);
        let run = crate::sub_agent_dispatch::run_reviewer(
            crate::sub_agent_dispatch::ReviewParent {
                project_root: &self.agent.project_root,
                db: &self.db,
                thread_id: &self.id,
                turn_id: &turn_id,
                tools: &self.agent.tools,
                notes_vault: config.notes_vault.clone(),
                bg_agents: &self.bg_agents,
                sub_agent_cache: &self.sub_agent_cache,
                thread_allows: &self.thread_allows,
                cancel: cancel.clone(),
            },
            crate::review::reviewer_config(&reviewer),
            &prompt,
            &reviewer_sink,
        )
        .await;
        // The review, when the reviewer finished; otherwise the turn ends
        // as the reviewer's run did, and the history says it was
        // interrupted, as Codex's does for any review without output.
        let (output, reason) = match run {
            _ if cancel.is_cancelled() => (None, TurnEndReason::Cancelled),
            Ok((TurnOutcome::Finished { .. }, Some(answer))) => (
                Some(crate::review::parse_review_output(&answer)),
                TurnEndReason::Complete,
            ),
            Ok((TurnOutcome::Finished { .. }, None)) => (None, TurnEndReason::Complete),
            Ok((TurnOutcome::Abandoned, _)) => (None, TurnEndReason::Cancelled),
            Ok((TurnOutcome::Aborted(message), _)) => (None, TurnEndReason::Error { message }),
            Ok((TurnOutcome::Declined { message, category }, _)) => {
                (None, TurnEndReason::Declined { message, category })
            }
            Ok((TurnOutcome::BudgetSpent(message), _)) => {
                (None, TurnEndReason::BudgetSpent { message })
            }
            Err(e) => (
                None,
                TurnEndReason::Error {
                    message: format!("{e:#}"),
                },
            ),
        };
        let recorded =
            crate::review::exit_review_mode(&self.db, &self.id, output.as_ref(), &meter).await;
        let reason = match recorded {
            Ok(()) => reason,
            Err(e) => TurnEndReason::Error {
                message: format!("couldn't record the review: {e:#}"),
            },
        };
        meter.emit(EngineEvent::TurnSummary {
            turn_id: turn_id.clone(),
            usage: meter.usage(),
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
        meter.emit(EngineEvent::TurnEnd { turn_id, reason });
        Ok(())
    }

    /// The last turn's request for a suggested next prompt, if it ended
    /// with a reply and suggestions are on.
    pub fn take_suggestion_request(&self) -> Option<crate::prompt_suggestion::Request> {
        self.suggestion
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Take the messages sent to the turn that didn't reach the model, oldest
    /// first.
    ///
    /// A client that sends [`EngineCommand::QueueNext`] calls this after each
    /// turn, once it has stopped sending. One is left over when the turn was
    /// cancelled, stopped on a limit or failed, or when it arrived just as the
    /// turn ended. Left alone, it would go out with the next prompt.
    pub fn take_queued_steers(
        &mut self,
        cmd_rx: &mut mpsc::Receiver<EngineCommand>,
    ) -> Vec<crate::engine::Steer> {
        CommandInbox::new(cmd_rx, &mut self.queued_steers).take_steers()
    }

    /// Replace the provider (e.g., after switching models or providers).
    pub fn update_provider(&mut self, config: &KodaConfig) {
        self.provider = providers::create_provider(&config.provider_settings());
    }
}

#[cfg(test)]
mod cancel_handle_tests {
    //! #1216 — [`ThreadCancel`] regression tests.
    //!
    //! These pin the Gemini-style cascade primitive's contract:
    //!
    //! 1. `interrupt()` fires the current root (cascade to children).
    //! 2. `interrupt()` swaps in a fresh root (subsequent `current()`
    //!    returns an UN-cancelled token — the thread is reusable).
    //! 3. The cloneable handle aliases the same `Arc` so an `interrupt()`
    //!    on a clone is observed by every other clone (this is what
    //!    lets the TUI key handler interrupt across the `&mut self.thread`
    //!    borrow held by the `run_turn` future).
    use super::ThreadCancel;
    use std::time::Duration;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn interrupt_fires_current_root_cascading_to_children() {
        let h = ThreadCancel::new();
        let child = h.current().child_token();
        let grandchild = child.child_token();
        assert!(!child.is_cancelled());
        assert!(!grandchild.is_cancelled());

        h.interrupt();
        // tokio::CancellationToken cascade is synchronous on `cancel()`,
        // so children observe immediately on the next poll.
        assert!(child.is_cancelled(), "child must observe cascade");
        assert!(grandchild.is_cancelled(), "grandchild must observe cascade");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn interrupt_swaps_in_fresh_root_so_thread_stays_usable() {
        let h = ThreadCancel::new();
        let pre = h.current();
        h.interrupt();
        assert!(pre.is_cancelled(), "old root must be fired");
        let post = h.current();
        assert!(
            !post.is_cancelled(),
            "new root must be un-cancelled (else next turn is born dead)"
        );
        // And further children of the new root are independent of the old.
        let new_child = post.child_token();
        assert!(!new_child.is_cancelled());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cloned_handles_share_underlying_arc() {
        let h1 = ThreadCancel::new();
        let h2 = h1.clone();
        let child_via_h1 = h1.current().child_token();

        // Interrupt on the *clone* must cascade to children derived
        // from the original — this is the key invariant that lets
        // the TUI's detached handle interrupt mid-turn.
        h2.interrupt();
        assert!(
            child_via_h1.is_cancelled(),
            "clone's interrupt must fire the shared root"
        );

        // And after the swap, both handles see the same fresh root.
        let a = h1.current();
        let b = h2.current();
        assert!(!a.is_cancelled());
        assert!(!b.is_cancelled());
        // Firing through h1 cancels b's snapshot too (same root).
        h1.interrupt();
        assert!(a.is_cancelled());
        assert!(b.is_cancelled());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn interrupt_unblocks_a_waiter() {
        // Exercises the same race that powers the WaitTask escape
        // hatch: a future awaiting `cancel.cancelled()` must wake up
        // promptly when interrupt fires from another task.
        let h = ThreadCancel::new();
        let token = h.current();
        let h_for_fire = h.clone();
        let waiter = tokio::spawn(async move { token.cancelled().await });
        tokio::spawn(async move { h_for_fire.interrupt() });
        // The waiter wakes on the interrupt itself; the timeout only guards
        // against a hang, not a slow runner.
        tokio::time::timeout(Duration::from_secs(10), waiter)
            .await
            .expect("the interrupt wakes the waiter")
            .unwrap();
    }
}
