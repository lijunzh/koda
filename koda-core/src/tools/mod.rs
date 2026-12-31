//! Tool registry and execution engine.
//!
//! Each tool is a function that takes JSON arguments and returns a string result.
//! Path validation is enforced here to prevent directory traversal.
//!
//! ## Available tools
//!
//! | Tool | Module | Effect | Description |
//! |---|---|---|---|
//! | **Read** | `file_tools` | ReadOnly | Read file contents with line numbers |
//! | **Write** | `file_tools` | LocalMutation | Create or overwrite a file |
//! | **Edit** | `file_tools` | LocalMutation | Find-and-replace in an existing file |
//! | **List** | `file_tools` | ReadOnly | List files and directories |
//! | **Bash** | `shell` | LocalMutation | Execute shell commands (with background mode) |
//! | **Grep** | `grep` | ReadOnly | Recursive text search (respects .gitignore) |
//! | **Glob** | `glob_tool` | ReadOnly | Find files by glob pattern |
//! | **WebFetch** | `web_fetch` | RemoteAction | Fetch URL content (HTML→text) |
//! | **WebSearch** | `web_search` | ReadOnly | Web search via the provider, Brave or DuckDuckGo |
//! | **InvokeAgent** | `agent` | ReadOnly | Delegate task to a sub-agent |
//! | **ListAgents** | `agent` | ReadOnly | List available sub-agents |
//! | **SpawnAgent** | `spawn_agent` | ReadOnly | Codex-compatible peer-spawn (synonym for InvokeAgent) |
//! | **TodoWrite** | `todo` | ReadOnly | Update thread task list (no FS impact) |
//! | **AskUser** | `ask_user` | ReadOnly | Ask the user a question |
//! | **WrapUp** | `wrap_up` | ReadOnly | The next-step box at the end of a turn |
//! | **ActivateSkill** | `skills` | ReadOnly | Load a skill's instructions |
//! | **ListSkills** | `skills` | ReadOnly | List available skills |
//!
//! And, not in the table: `Monitor`, `TaskStop`, `WriteStdin`, `SendMessage`,
//! `RecallContext`, `SearchThreads`, `ReadThread` and the goal tools. The whole
//! list is [`crate::tools::ToolCatalog::all_builtin_tool_names`], which the
//! manual's page on tools is tested against.
//!
//! ## Safety model
//!
//! Every tool call is classified by `ToolEffect` and checked against the
//! current approval mode before execution. See
//! [`crate::tools::ToolCatalog::classify_call`] for the per-call entry point and
//! each tool's `Tool::classify` impl for the actual logic.

/// Effect classification for tool calls: `koda-command`'s, under its old
/// path.
pub use koda_command::ToolEffect;

/// Classify a built-in tool by name.
///
/// Sub-agent invocation tool (`InvokeAgent`, `ListAgents`).
pub mod agent;
pub mod ask_user;
pub mod bg_output;
pub mod bg_process;
/// Read-only tool metadata catalog (#1265 item 5, PR-1/N).
/// Owns built-in definitions + the MCP manager slot. `ToolRegistry`
/// composes one of these and delegates the read-only methods.
pub mod catalog;
pub use catalog::ToolCatalog;
/// `Tool` trait + `ToolExecCtx` (#1265 item 5, PR-3/N). The seam for
/// the per-tool migration that follows in PR-4..PR-N. Each migrated
/// tool becomes a unit struct implementing this trait, replacing its
/// arms in the `classify_tool` / `execute()` / `is_mutating_tool` /
/// `extract_file_path` matches with co-located methods.
pub mod tool_trait;
pub use tool_trait::{DynTool, Tool, ToolExecCtx, boxed};
/// Background sub-agents, as in Claude Code.
pub mod bg_agents;
pub mod calendar;
/// File CRUD tools (`Read`, `Write`, `Edit`, `Delete`, `List`).
pub mod file_tools;
pub mod folder_request;
pub mod fuzzy;
/// Glob pattern search tool (`Glob`).
pub mod glob_tool;
/// The model's goal tools (`GetGoal`, `CreateGoal`, `UpdateGoal`).
pub mod goal;
/// Recursive text search tool (`Grep`).
pub mod grep;
pub mod jobs;
/// The web addresses that open without asking.
pub mod known_addresses;
pub mod mail;
/// Images sent from files: scaled and recompressed to the model's limits.
pub mod media;
/// `@` mentions, read under the Read tool's rules.
pub mod mention;
pub mod messages;
/// `Monitor` and `TaskStop`, as in Claude Code.
pub mod monitor;
/// What Read returns for a Jupyter notebook.
pub mod notebook;
/// What Read returns for a PDF.
pub mod pdf;
/// On-demand conversation history retrieval (`RecallContext`).
pub mod recall;
/// Shell command execution tool (`Bash`).
pub mod shell;
/// Skill discovery and activation tools (`ListSkills`, `ActivateSkill`).
pub mod skill_tools;
/// Sub-agent spawn tool — codex v2 peer-style (`SpawnAgent`). (#1325 Phase 5a)
pub mod spawn_agent;
/// A background command's terminal, which `WriteStdin` types into.
pub mod terminal;
/// Other threads' conversations (`SearchThreads`, `ReadThread`).
pub mod thread_archive;
pub mod thread_messages;
/// Thread-scoped task list tool (`TodoWrite`).
pub mod todo;
/// Pre-flight validation for tool calls (runs before approval).
pub mod validate;
/// HTTP fetch tool (`WebFetch`).
pub mod web_fetch;
/// Web search tool (`WebSearch`).
pub mod web_search;
/// The next-step box at the end of a turn (`WrapUp`).
pub mod wrap_up;
/// Where `Write` and `Edit` write: through a worker in the kernel sandbox.
pub(crate) mod write_sandbox;
/// Typing into a background command's terminal (`WriteStdin`).
pub mod write_stdin;

use anyhow::Result;
use koda_sandbox::fs::{FileSystem, LocalFileSystem};
use path_clean::PathClean;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use crate::closed_folders::Reader;
use crate::output_caps::OutputCaps;

use crate::providers::ToolDefinition;

/// Shared file-read cache: tracks `(size, mtime, sha256_hex)` per cache key.
///
/// The SHA-256 field is populated on full-file reads and used by `edit_file`
/// to detect whether the file changed between when the model last read it and
/// when it attempts an edit (Gemini CLI strategy, better than mtime-only because
/// mtime has 1-second granularity and can miss sub-second bash mutations).
///
/// `sha256_hex` is empty for line-range reads where only a slice was fetched.
///
/// Wrapped in `Arc` so parent and sub-agent `ToolRegistry` instances
/// share the same cache: a file one agent read isn't stale to another.
pub type FileReadCache = Arc<std::sync::Mutex<HashMap<String, (u64, SystemTime, String)>>>;

/// Tracks which tool last wrote each absolute file path.
///
/// Keyed by canonical `PathBuf`; value is `(tool_name, when)` using a
/// monotonic `Instant`. Populated on every successful Write and Edit so
/// the validation layer can include the responsible tool in staleness
/// error messages (#804 item 7).
pub type LastWriterCache = Arc<std::sync::Mutex<HashMap<PathBuf, (String, std::time::Instant)>>>;

/// Tracks the most recent successful Bash invocation.
///
/// Stores `(command_snippet, when)`. Only the latest call is kept — enough
/// context to tell the model "Bash ran 2s ago, it may have changed the file".
pub type LastBashCache = Arc<std::sync::Mutex<Option<(String, std::time::Instant)>>>;

/// Result of executing a tool.
///
/// The `success` field is set automatically by `ToolRegistry::execute()` —
/// `Ok(…)` → `true`, `Err(…)` → `false`. Individual tool functions just
/// return `Result<String>`.
///
/// ```
/// use koda_core::tools::ToolResult;
///
/// let ok = ToolResult {
///     output: "done".into(),
///     success: true,
///     full_output: None,
///     images: Vec::new(),
///     exit_code: None,
/// };
/// assert!(ok.success);
/// ```
#[derive(Debug, Clone)]
pub struct ToolResult {
    /// The tool's output string (model-facing; may be a summary for Bash).
    pub output: String,
    /// Whether the tool executed successfully.
    ///
    /// Set automatically by `ToolRegistry::execute()` — `Ok(…)` → `true`,
    /// `Err(…)` → `false`. Individual tools never set this directly;
    /// they just return `Result<String>`. Bash is the exception: it
    /// returns the output of a command that failed, with `false`.
    pub success: bool,
    /// Full untruncated output, stored separately in DB for later retrieval.
    ///
    /// Only populated by Bash when output exceeds the summary threshold.
    /// `RecallContext` can search this to retrieve details the model didn't
    /// see in its context window.
    pub full_output: Option<String>,
    /// Images the tool returns, such as Read's for an image file: sent to
    /// the model with the result where the model takes images.
    pub images: Vec<crate::providers::ImageData>,
    /// The exit code of the command a `Bash` call ran, for the
    /// client's command card, as Codex's `commandExecution` item has its
    /// `exitCode`. `None` for other tools and for a command that never
    /// exited (it was stopped or went to the background).
    pub exit_code: Option<i32>,
}

/// Run a command registered as `running` to its result; a no to a host it
/// reaches for stops it (dropping it kills its processes), as Codex cancels
/// the execution.
async fn watch_network(
    running: &crate::network_approval::CallRegistration,
    work: impl std::future::Future<Output = ToolResult>,
) -> ToolResult {
    running.watch(work).await.unwrap_or_else(|told| ToolResult {
        output: told,
        success: false,
        full_output: None,
        images: Vec::new(),
        exit_code: None,
    })
}

/// Convert a `Result<String>` (the legacy free-function return shape)
/// into a `ToolResult` with consistent error formatting.
///
/// Used by `Tool` trait implementations that delegate to existing free
/// functions returning `Result<String>` (PR-4..PR-N migrations of
/// #1265 item 5). The error formatting (`{:#}` walks the anyhow
/// context chain per #1232 §4) matches the centralized post-match
/// converter in `ToolRegistry::execute` byte-for-byte — no behavior
/// drift between migrated and not-yet-migrated tools.
///
/// `full_output` is always `None` here; tools that produce truncated
/// output (currently only `Bash`) populate it themselves by
/// constructing `ToolResult` directly.
pub fn wrap_result(r: anyhow::Result<String>) -> ToolResult {
    match r {
        Ok(output) => ToolResult {
            output,
            success: true,
            full_output: None,
            images: Vec::new(),
            exit_code: None,
        },
        Err(e) => ToolResult {
            output: format!("Error: {e:#}"),
            success: false,
            full_output: None,
            images: Vec::new(),
            exit_code: None,
        },
    }
}

/// The `User-Agent` Koda's web tools send: who is asking and where to read
/// about it, never a browser's string. OpenClaw identifies itself the same
/// way, and Anthropic and OpenAI name the agents that fetch for their
/// models.
pub const USER_AGENT: &str = concat!(
    "Koda/",
    env!("CARGO_PKG_VERSION"),
    " (AI coding agent; +",
    env!("CARGO_PKG_REPOSITORY"),
    ")"
);

/// What Read's description adds for a model that takes images.
pub const READ_IMAGES_NOTE: &str = " An image file (PNG, JPEG, GIF, WebP) comes back as an \
    image you can see, scaled down if it is large.";

/// The tool registry: maps tool names to their definitions and handlers.
pub struct ToolRegistry {
    project_root: PathBuf,
    /// Koda's folder, which the user's skills and agents come from
    /// ([`crate::config::KodaConfig::koda_home`]).
    koda_home: Option<PathBuf>,
    /// Read-only tool metadata — built-in definitions and the MCP
    /// manager slot. Extracted into [`ToolCatalog`] in #1265 item 5
    /// PR-1; `ToolRegistry` delegates `get_definitions`,
    /// `all_builtin_tool_names`, `has_tool`, `classify_tool_with_mcp`,
    /// `set_mcp_manager`, and `mcp_manager` to it. Pre-#1265 these
    /// were two separate fields (`definitions: HashMap<...>` and
    /// `mcp_manager: RwLock<Option<...>>`) on this struct.
    catalog: ToolCatalog,
    read_cache: FileReadCache,
    /// Filesystem abstraction — `LocalFileSystem` by default. Reads go
    /// through it; writes go through [`Self::write_sandbox`] when the kernel
    /// sandbox is available, and through it only when it isn't
    /// ([`write_sandbox::CallFileSystem`]).
    /// Explicit `+ Send + Sync` is required: trait objects don't
    /// auto-inherit auto-traits from the supertrait, so without these
    /// bounds `ToolRegistry` becomes `!Send` and any future holding
    /// it (e.g. `execute_sub_agent`) cannot be `tokio::spawn`'d.
    fs: Arc<dyn FileSystem + Send + Sync>,
    /// The sandboxed workers `Write` and `Edit` write through, one per
    /// policy, as Codex's `apply_patch` writes through its sandboxed
    /// filesystem helper.
    write_sandbox: write_sandbox::WriteSandbox,
    /// Per-file last-writer tracking for richer staleness errors (#804 item 7).
    last_writer: LastWriterCache,
    /// Most recent Bash invocation for staleness error context (#804 item 7).
    last_bash: LastBashCache,
    /// Discovered skills.
    pub skill_registry: crate::skills::SkillRegistry,
    /// The most tokens a goal may use (`max_goal_token_budget`), for
    /// `CreateGoal`.
    pub max_goal_token_budget: Option<i64>,
    /// Database handle for tools that need thread access (RecallContext).
    db: std::sync::RwLock<Option<std::sync::Arc<koda_state::db::Database>>>,
    /// Current thread ID (for RecallContext).
    thread_id: std::sync::RwLock<Option<String>>,
    /// The other threads, as this one may see them
    /// ([`Self::set_thread_archive`]).
    thread_archive: std::sync::RwLock<Option<Arc<dyn thread_archive::ThreadArchive>>>,

    /// The scheduled jobs, for `ScheduleJob` ([`Self::set_job_keeper`]).
    job_keeper: std::sync::RwLock<Option<Arc<dyn jobs::JobKeeper>>>,
    /// The Mac's own apps ([`Self::set_mac_apps`]).
    mac_apps: std::sync::RwLock<Option<Arc<dyn crate::mac_apps::MacApps>>>,
    /// The way to the other threads, for the tools that write to them
    /// ([`Self::set_thread_post`]).
    thread_post: std::sync::RwLock<Option<Arc<dyn thread_messages::ThreadPost>>>,
    /// The messages to them that were let through.
    outbox: Arc<thread_messages::Outbox>,
    /// The model provider's own web search, set each turn from the
    /// provider and model ([`Self::set_web_searcher`]).
    web_searcher: std::sync::RwLock<Option<Arc<dyn crate::providers::WebSearcher>>>,
    /// The model call that answers `WebFetch`'s questions
    /// ([`Self::set_page_reader`]).
    page_reader: std::sync::RwLock<Option<Arc<dyn web_fetch::PageReader>>>,
    /// Where sub-agents' approvals go ([`Self::set_approver`]).
    approver: std::sync::RwLock<Option<Arc<dyn crate::approval_flow::Approver>>>,
    /// The sub-agent this registry's thread runs for, whose turns ask the
    /// approver instead of their client ([`Self::set_asking_agent`]).
    asking_agent: std::sync::RwLock<Option<crate::approval_flow::AskingAgent>>,
    /// The commands running now and the answers about hosts off the
    /// proxy's allow-list ([`Self::network_approvals`]).
    network: Arc<crate::network_approval::NetworkApprovals>,
    /// The thread's event sink, which outlives a turn
    /// ([`Self::set_thread_sink`]).
    thread_sink: std::sync::RwLock<Option<std::sync::Weak<dyn crate::engine::EngineSink>>>,
    /// The thread's `WebSearch` budget, which its sub-agents' registries
    /// share ([`Self::with_web_search_budget`]).
    web_search_budget: Arc<web_search::WebSearchBudget>,
    /// The addresses `WebFetch` opens in Auto without asking, which the
    /// thread's sub-agents share ([`Self::with_known_addresses`]).
    known_addresses: known_addresses::KnownAddresses,
    /// What the second model goes by, shared the same way
    /// ([`Self::with_reviews`]).
    reviews: crate::auto_review::Reviews,
    /// Context-scaled output caps for all tools.
    pub caps: OutputCaps,
    /// Background process registry — tracks processes spawned with `background: true`.
    /// Dropped (SIGTERM all) when the thread ends.
    pub bg_registry: bg_process::BgRegistry,
    /// Trust mode — determines sandbox configuration for Bash tool.
    trust: crate::trust::TrustMode,
    /// Active sandbox policy. Phase 5 PR-2 of #934 wires this through
    /// the Bash dispatch path so per-agent variation becomes possible.
    /// Today every constructor seeds it with `SandboxPolicy::strict_default()`
    /// so behavior is byte-for-byte unchanged — PR-3 starts populating it
    /// with non-default values via [`crate::sandbox::policy_for_agent`].
    sandbox_policy: koda_sandbox::SandboxPolicy,
    /// The policy a command run in another mode than [`Self::trust`] is
    /// narrowed from ([`Self::policy_in`]): one installed with
    /// [`Self::with_sandbox_policy`], a sub-agent's composed over its
    /// parent's, which no mode may widen. `None` for a thread's own
    /// registry, whose commands take the mode's own policy.
    mode_base: Option<koda_sandbox::SandboxPolicy>,
    /// Loopback port of the per-thread HTTP CONNECT proxy (Phase 3b of
    /// #934). When `Some`, [`crate::sandbox::build_with_loopback`] attaches the
    /// canonical `HTTPS_PROXY`/`NO_PROXY`/etc. env-var bouquet to every
    /// Bash invocation so child processes route HTTP through the proxy.
    /// `None` (default) preserves the pre-3b unfiltered behavior —
    /// thread code opts in by calling [`Self::set_proxy_port`].
    proxy_port: std::sync::RwLock<Option<u16>>,
    /// Whether the thread's model takes images, so Read returns an
    /// image as one (Read v2). Set per turn by the thread.
    takes_images: std::sync::atomic::AtomicBool,
    /// Whether Bash searches stand in for `Grep`, `Glob` and `List`
    /// ([`crate::shell_search`]).
    shell_search: std::sync::atomic::AtomicBool,
    /// Whether the thread's model takes PDFs, so Read returns a short PDF
    /// whole (Read v2). Set per turn by the thread.
    takes_pdfs: std::sync::atomic::AtomicBool,
    /// Loopback port of the per-thread SOCKS5 proxy (Phase 3d.1 of
    /// #934). When `Some`, [`crate::sandbox::build_with_loopback`] appends
    /// `ALL_PROXY=socks5h://127.0.0.1:port` (+ lowercase alias) so
    /// raw-TCP clients (git over ssh, gRPC) that ignore `HTTPS_PROXY`
    /// also route through the hostname-filtered proxy. Independent
    /// from `proxy_port` so tests can attach one without the other.
    socks5_port: std::sync::RwLock<Option<u16>>,
    /// The user's notes vault (`notes_vault`), resolved: a Write or Edit
    /// there asks first ([`crate::trust`]) and runs only once approved
    /// ([`CallApproval`]). Set per turn by the thread, and from the
    /// parent's for a sub-agent.
    notes_vault: std::sync::RwLock<Option<PathBuf>>,
    /// Which folders are closed to the thread, asked before each call; a
    /// sub-agent has its parent's. `None` where nothing keeps such a list.
    folder_access: std::sync::RwLock<Option<crate::closed_folders::SharedSource>>,
}

/// What the person allowed a call beyond what its mode lets through,
/// handed from the dispatcher to [`ToolRegistry::execute_in`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CallApproval {
    /// The call asked and was approved: by the person, or by a "this
    /// thread" answer that covers it. Only then may a Write or Edit land
    /// in the notes vault.
    pub confirmed: bool,
    /// The person allowed writing in the notes vault for the rest of the
    /// thread ([`crate::trust::notes_vault_key`]): an Auto command's
    /// sandbox may then write there too (its `.git` aside), as Codex adds a
    /// granted root to the sandbox's writable roots.
    pub vault_granted: bool,
}

/// Where a Write or Edit may land: the project and temp directories, and
/// the notes vault once the call was approved.
#[derive(Debug, Clone, Copy)]
pub struct WriteScope<'a> {
    /// The project root relative paths resolve against.
    pub project_root: &'a Path,
    /// The notes vault, if the thread has one.
    pub notes_vault: Option<&'a Path>,
    /// Whether this call was approved to write in the vault.
    pub vault_approved: bool,
}

impl<'a> WriteScope<'a> {
    /// The project and temp directories only.
    pub fn project(project_root: &'a Path) -> Self {
        Self {
            project_root,
            notes_vault: None,
            vault_approved: false,
        }
    }
}

impl ToolRegistry {
    /// Create a new registry with all built-in tools.
    ///
    /// `max_context_tokens` scales all output caps (see `OutputCaps`).
    pub fn new(project_root: PathBuf, max_context_tokens: usize) -> Self {
        Self::with_trust(
            project_root,
            max_context_tokens,
            crate::trust::TrustMode::Auto,
        )
    }

    /// Create a new registry with a specific trust mode, with Koda's folder
    /// from the environment ([`koda_config::config_dir`]).
    pub fn with_trust(
        project_root: PathBuf,
        max_context_tokens: usize,
        trust: crate::trust::TrustMode,
    ) -> Self {
        let koda_home = koda_config::config_dir().ok();
        Self::with_trust_in(project_root, max_context_tokens, trust, koda_home)
    }

    /// [`Self::with_trust`] with Koda's folder `koda_home`: a thread's
    /// ([`crate::config::KodaConfig::koda_home`]), so its tools read the
    /// server's folder and not the environment's.
    pub fn with_trust_in(
        project_root: PathBuf,
        max_context_tokens: usize,
        trust: crate::trust::TrustMode,
        koda_home: Option<PathBuf>,
    ) -> Self {
        // Built-in tool definitions and the MCP manager slot moved
        // into [`ToolCatalog`] in #1265 item 5 PR-1. Construction is
        // a single call now — the per-tool `definitions()` walk
        // lives inside `ToolCatalog::new()`.
        let catalog = ToolCatalog::new();
        let skill_registry =
            crate::skills::SkillRegistry::discover_in(&project_root, koda_home.as_deref());
        // The mode's own policy, which keeps `.git` read-only and Plan's
        // project read-only in the kernel.
        let sandbox_policy = crate::sandbox::policy_for_agent(trust, &project_root);

        Self {
            project_root,
            koda_home,
            catalog,
            read_cache: Arc::new(std::sync::Mutex::new(HashMap::new())),
            fs: Arc::new(LocalFileSystem::new()),
            write_sandbox: Default::default(),
            last_writer: Arc::new(std::sync::Mutex::new(HashMap::new())),
            last_bash: Arc::new(std::sync::Mutex::new(None)),
            skill_registry,
            max_goal_token_budget: None,
            db: std::sync::RwLock::new(None),
            thread_id: std::sync::RwLock::new(None),
            thread_archive: std::sync::RwLock::new(None),
            job_keeper: std::sync::RwLock::new(None),
            mac_apps: std::sync::RwLock::new(None),
            thread_post: std::sync::RwLock::new(None),
            outbox: Arc::default(),
            web_searcher: std::sync::RwLock::new(None),
            page_reader: std::sync::RwLock::new(None),
            approver: std::sync::RwLock::new(None),
            asking_agent: std::sync::RwLock::new(None),
            network: Default::default(),
            thread_sink: std::sync::RwLock::new(None),
            web_search_budget: Default::default(),
            known_addresses: Default::default(),
            reviews: Default::default(),
            caps: OutputCaps::for_context(max_context_tokens),
            bg_registry: bg_process::BgRegistry::new(),
            // Phase 5 PR-2 of #934: seed with strict_default(). Callers
            // can override via [`Self::with_sandbox_policy`] (sub-agent
            // dispatch does this; the main agent inherits the default).
            // A Plan registry (a headless `--mode plan` run) starts from
            // Plan's policy instead, which makes the project read-only in
            // the kernel sandbox as well as at the trust layer.
            sandbox_policy,
            mode_base: None,
            trust,
            proxy_port: std::sync::RwLock::new(None),
            takes_images: std::sync::atomic::AtomicBool::new(false),
            shell_search: std::sync::atomic::AtomicBool::new(false),
            takes_pdfs: std::sync::atomic::AtomicBool::new(false),
            socks5_port: std::sync::RwLock::new(None),
            notes_vault: std::sync::RwLock::new(None),
            folder_access: std::sync::RwLock::new(None),
        }
    }

    /// Koda's folder this registry's tools read
    /// ([`crate::config::KodaConfig::koda_home`]).
    pub fn koda_home(&self) -> Option<&Path> {
        self.koda_home.as_deref()
    }

    /// Share an existing file-read cache (e.g. from the parent agent).
    ///
    /// A sub-agent that shares the parent's cache can edit a file the parent
    /// read without the edit being refused as stale.
    pub fn with_shared_cache(mut self, cache: FileReadCache) -> Self {
        self.read_cache = cache;
        self
    }

    /// Override the active sandbox policy.
    ///
    /// Phase 5 PR-2 of #934. Builder-style; chains after `with_trust`
    /// (or `new`). Sub-agent dispatch uses this to install the policy
    /// produced by [`crate::sandbox::policy_for_agent`] on the child's
    /// registry. The main agent path doesn't call this and inherits
    /// the `strict_default()` seed from `with_trust` — byte-for-byte
    /// unchanged behavior in PR-2.
    ///
    /// The policy is also the most a command may have in any mode: a
    /// command run in another mode than the registry's is narrowed from it
    /// ([`Self::policy_in`]), never given a broader one.
    pub fn with_sandbox_policy(mut self, policy: koda_sandbox::SandboxPolicy) -> Self {
        self.mode_base = Some(policy.clone());
        self.sandbox_policy = policy;
        self
    }

    /// The sandbox policy a command run in `mode` gets. The registry's own
    /// in its own mode. In another, as when a thread a person answers
    /// changed mode since its tools were built, the mode's policy: one
    /// started in Plan can write after a switch to Auto, and the reverse
    /// can't. A sub-agent's policy, composed over its parent's
    /// ([`Self::with_sandbox_policy`]), only narrows: a Plan sub-agent's
    /// project stays read-only whatever mode its commands are run in, and
    /// keeps its parent's denies, as a Codex child's sandbox is the one its
    /// own config was given.
    pub fn policy_in(
        &self,
        mode: crate::trust::TrustMode,
    ) -> std::borrow::Cow<'_, koda_sandbox::SandboxPolicy> {
        use std::borrow::Cow;
        if mode == self.trust {
            return Cow::Borrowed(&self.sandbox_policy);
        }
        Cow::Owned(match &self.mode_base {
            Some(base) => crate::sandbox::compose_child_policy(base, mode, &self.project_root),
            None => {
                // Local ports are the thread's setting, not the mode's
                // ([`crate::config::KodaConfig::allow_local_binding`]): kept,
                // as the thread keeps it whatever its mode. The rest of what
                // is the thread's own, its proxies and a granted notes vault,
                // goes onto each command, not into this policy.
                let mut policy = crate::sandbox::policy_for_agent(mode, &self.project_root);
                policy.net.allow_local_binding = self.sandbox_policy.net.allow_local_binding;
                policy
            }
        })
    }

    /// Let commands use every local port, both ways: the thread's
    /// `[sandbox] allow_local_binding` ([`crate::config::KodaConfig::allow_local_binding`]).
    pub fn set_local_binding(&mut self, allow: bool) {
        self.sandbox_policy.net.allow_local_binding = allow;
    }

    /// Borrow the active sandbox policy. Used by the Bash dispatch
    /// path to thread the per-registry policy into
    /// [`crate::sandbox::build_with_loopback`].
    pub fn sandbox_policy(&self) -> &koda_sandbox::SandboxPolicy {
        &self.sandbox_policy
    }

    /// Inject a custom [`FileSystem`] implementation, which reads go
    /// through, and writes too when the kernel sandbox is unavailable.
    /// With a sandbox, `Write` and `Edit` write through a sandboxed worker
    /// whatever this is (`write_sandbox`).
    pub fn set_fs(&mut self, fs: Arc<dyn FileSystem + Send + Sync>) {
        self.fs = fs;
    }

    /// Get a clone of the `Arc` file-read cache for sharing with sub-agents.
    pub fn file_read_cache(&self) -> FileReadCache {
        Arc::clone(&self.read_cache)
    }

    /// Get a clone of the last-writer cache for passing to validation.
    pub fn last_writer_cache(&self) -> LastWriterCache {
        Arc::clone(&self.last_writer)
    }

    /// Get a clone of the last-bash cache for passing to validation.
    pub fn last_bash_cache(&self) -> LastBashCache {
        Arc::clone(&self.last_bash)
    }

    /// Attach database + thread for tools that need history access.
    pub fn set_thread(&self, db: std::sync::Arc<koda_state::db::Database>, thread_id: String) {
        if let Ok(mut guard) = self.db.write() {
            *guard = Some(db);
        }
        if let Ok(mut guard) = self.thread_id.write() {
            *guard = Some(thread_id);
        }
    }

    /// Let `SearchThreads` and `ReadThread` reach other threads through
    /// `archive`, which the host that opened this thread makes for it.
    /// Without one they answer that they can't.
    pub fn set_thread_archive(&self, archive: Arc<dyn thread_archive::ThreadArchive>) {
        if let Ok(mut guard) = self.thread_archive.write() {
            *guard = Some(archive);
        }
    }

    /// Use `budget` for `WebSearch`: the thread's own, or its parent's
    /// for a sub-agent, so every agent in a thread draws on one budget.
    pub fn with_web_search_budget(mut self, budget: Arc<web_search::WebSearchBudget>) -> Self {
        self.web_search_budget = budget;
        self
    }

    /// The `WebSearch` budget this registry draws on.
    pub fn web_search_budget(&self) -> Arc<web_search::WebSearchBudget> {
        Arc::clone(&self.web_search_budget)
    }

    /// Share `known`, the parent's, with a sub-agent's registry.
    pub fn with_known_addresses(mut self, known: known_addresses::KnownAddresses) -> Self {
        self.known_addresses = known;
        self
    }

    /// Let the model keep scheduled jobs, through `keeper`. Without one it isn't
    /// offered `ScheduleJob`.
    pub fn set_job_keeper(&self, keeper: Arc<dyn jobs::JobKeeper>) {
        if let Ok(mut guard) = self.job_keeper.write() {
            *guard = Some(keeper);
        }
    }

    /// What keeps the scheduled jobs, where a scheduler runs.
    pub(crate) fn job_keeper(&self) -> Option<Arc<dyn jobs::JobKeeper>> {
        self.job_keeper.read().ok().and_then(|g| g.clone())
    }

    /// Let the model read what the user turned on of the Mac's own apps, through
    /// `apps`. Without them it isn't offered the tools of [`calendar`],
    /// [`mail`] and [`messages`].
    pub fn set_mac_apps(&self, apps: Arc<dyn crate::mac_apps::MacApps>) {
        if let Ok(mut guard) = self.mac_apps.write() {
            *guard = Some(apps);
        }
    }

    /// The Mac's own apps, where there are any.
    pub(crate) fn mac_apps(&self) -> Option<Arc<dyn crate::mac_apps::MacApps>> {
        self.mac_apps.read().ok().and_then(|g| g.clone())
    }

    /// Let the model write to the user's other threads, through `post`. Without
    /// one it isn't offered [`thread_messages`]' tools.
    pub fn set_thread_post(&self, post: Arc<dyn thread_messages::ThreadPost>) {
        if let Ok(mut guard) = self.thread_post.write() {
            *guard = Some(post);
        }
    }

    /// The way to the other threads, where they can be written to.
    pub(crate) fn thread_post(&self) -> Option<Arc<dyn thread_messages::ThreadPost>> {
        self.thread_post.read().ok().and_then(|g| g.clone())
    }

    /// The messages that were let through.
    pub(crate) fn outbox(&self) -> &thread_messages::Outbox {
        &self.outbox
    }

    /// Share `reviews`, the parent's, with a sub-agent's registry.
    pub fn with_reviews(mut self, reviews: crate::auto_review::Reviews) -> Self {
        self.reviews = reviews;
        self
    }

    /// What the second model goes by in this thread.
    pub fn reviews(&self) -> &crate::auto_review::Reviews {
        &self.reviews
    }

    /// The addresses `WebFetch` opens in Auto without asking: what searches
    /// returned and what the user typed.
    pub fn known_addresses(&self) -> &known_addresses::KnownAddresses {
        &self.known_addresses
    }

    /// Answer `WebFetch`'s questions with `reader`: Haiku on a Claude model,
    /// the thread's model on any other. Set at the start of each turn, as
    /// the model can change between turns.
    pub fn set_page_reader(&self, reader: Option<Arc<dyn web_fetch::PageReader>>) {
        if let Ok(mut guard) = self.page_reader.write() {
            *guard = reader;
        }
    }

    /// Use the model provider's own web search for `WebSearch`, or (with
    /// `None`) Brave or DuckDuckGo. Set at the start of each turn, since
    /// the model can change between turns.
    pub fn set_web_searcher(&self, searcher: Option<Arc<dyn crate::providers::WebSearcher>>) {
        if let Ok(mut guard) = self.web_searcher.write() {
            *guard = searcher;
        }
    }

    /// Send sub-agents' approvals to `approver`, the thread's client. Without
    /// one, a sub-agent's call that needs a yes is refused.
    pub fn set_approver(&self, approver: Arc<dyn crate::approval_flow::Approver>) {
        self.network.set_approver(Arc::clone(&approver));
        if let Ok(mut guard) = self.approver.write() {
            *guard = Some(approver);
        }
    }

    /// Share `approvals` with another registry: a sub-agent's commands
    /// count as running for the thread's proxies, and its questions go to
    /// the thread's client.
    pub fn with_network_approvals(
        mut self,
        approvals: Arc<crate::network_approval::NetworkApprovals>,
    ) -> Self {
        self.network = approvals;
        self
    }

    /// What the thread's proxies ask about a host off their allow-list:
    /// the commands this registry runs, and the client's answers.
    pub fn network_approvals(&self) -> Arc<crate::network_approval::NetworkApprovals> {
        Arc::clone(&self.network)
    }

    /// Where a background agent reports what outlives its turn, such as the
    /// tokens it spends: the thread's own sink, not a turn's.
    pub fn set_thread_sink(&self, sink: std::sync::Weak<dyn crate::engine::EngineSink>) {
        if let Ok(mut guard) = self.thread_sink.write() {
            *guard = Some(sink);
        }
    }

    /// The thread's event sink, if one is set and still there.
    pub fn thread_sink(&self) -> Option<Arc<dyn crate::engine::EngineSink>> {
        self.thread_sink
            .read()
            .ok()
            .and_then(|g| g.as_ref().and_then(std::sync::Weak::upgrade))
    }

    /// Where sub-agents' approvals go, if anywhere.
    pub fn approver(&self) -> Option<Arc<dyn crate::approval_flow::Approver>> {
        self.approver.read().ok().and_then(|g| g.clone())
    }

    /// Mark this registry's thread as `agent`'s, a sub-agent: a call that
    /// needs a yes asks the [`Self::approver`] in the main thread, naming
    /// it, and with no approver it is refused.
    pub fn set_asking_agent(&self, agent: crate::approval_flow::AskingAgent) {
        if let Ok(mut guard) = self.asking_agent.write() {
            *guard = Some(agent);
        }
    }

    /// The sub-agent this registry's thread runs for, if it is one.
    pub fn asking_agent(&self) -> Option<crate::approval_flow::AskingAgent> {
        self.asking_agent.read().ok().and_then(|g| g.clone())
    }

    /// Attach an MCP connection manager and register its tools (#662).
    ///
    /// Called after MCP servers have connected and discovered their tools.
    /// Tool definitions are merged into the registry so the LLM can see them.
    ///
    /// Delegates to [`ToolCatalog::set_mcp_manager`] (#1265 item 5 PR-1).
    pub fn set_mcp_manager(&self, manager: Arc<tokio::sync::RwLock<crate::mcp::McpManager>>) {
        self.catalog.set_mcp_manager(manager);
    }

    /// Get the MCP manager (if attached). Delegates to
    /// [`ToolCatalog::mcp_manager`] (#1265 item 5 PR-1).
    pub fn mcp_manager(&self) -> Option<Arc<tokio::sync::RwLock<crate::mcp::McpManager>>> {
        self.catalog.mcp_manager()
    }

    /// Whether the model takes images: Read then returns an image file as
    /// one, and its description says so.
    pub fn set_takes_images(&self, takes: bool) {
        self.takes_images
            .store(takes, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether the model takes images, as last set.
    pub fn takes_images(&self) -> bool {
        self.takes_images.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Whether the model searches through the shell
    /// ([`crate::shell_search`]): Bash commands get its `grep` and `find`,
    /// and `Grep`, `Glob` and `List` answer as unknown tools.
    pub fn set_shell_search(&self, on: bool) {
        self.shell_search
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// The user's notes vault, resolved, or `None` for none.
    pub fn set_notes_vault(&self, vault: Option<PathBuf>) {
        if let Ok(mut slot) = self.notes_vault.write() {
            *slot = vault;
        }
    }

    /// Close folders to this thread as `source` says.
    pub fn set_folder_access(&self, source: Option<crate::closed_folders::SharedSource>) {
        if let Ok(mut slot) = self.folder_access.write() {
            *slot = source;
        }
    }

    /// What says which folders are closed, as last set.
    pub fn folder_access(&self) -> Option<crate::closed_folders::SharedSource> {
        self.folder_access.read().ok().and_then(|g| g.clone())
    }

    /// The same for a sub-agent of this thread.
    pub fn folder_access_for_agent(&self) -> Option<crate::closed_folders::SharedSource> {
        self.folder_access()
            .map(crate::closed_folders::for_sub_agent)
    }

    /// What is closed to this thread now; `None` for nothing.
    ///
    /// # Errors
    ///
    /// It can't be told. Nothing may run then.
    pub async fn closed_folders(&self) -> Result<Option<crate::closed_folders::Closed>> {
        let source = self.folder_access();
        crate::closed_folders::now(source.as_ref(), &self.project_root, self.koda_home()).await
    }

    /// Why the model may not use the file or folder that a call of a file tool
    /// names: it is closed to this thread. `None` for any other call.
    pub async fn refuses_path(&self, name: &str, args: &Value) -> Option<String> {
        if !FILE_TOOLS.contains(&name) {
            return None;
        }
        match self.closed_folders().await {
            Ok(closed) => refused_by(&closed?, name, args, &self.project_root),
            Err(e) => Some(format!("{e:#}")),
        }
    }

    /// The notes vault, as last set.
    pub fn notes_vault(&self) -> Option<PathBuf> {
        self.notes_vault.read().ok().and_then(|g| g.clone())
    }

    /// Whether the model searches through the shell, as last set.
    pub fn shell_search(&self) -> bool {
        self.shell_search.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Whether the model takes PDFs: Read then returns a short PDF whole.
    pub fn set_takes_pdfs(&self, takes: bool) {
        self.takes_pdfs
            .store(takes, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether the model takes PDFs, as last set.
    pub fn takes_pdfs(&self) -> bool {
        self.takes_pdfs.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Attach (or detach) the per-thread HTTP CONNECT proxy port.
    ///
    /// Called from [`crate::thread::KodaThread::new`] after spawning
    /// the always-on [`koda_sandbox::BuiltInProxy`]. Pass `None` to
    /// detach (Bash invocations revert to unfiltered network access —
    /// only used in standalone-ToolRegistry tests; production threads
    /// keep this set for their full lifetime). Lock-poisoning is
    /// non-fatal — we silently keep the previous value, matching the
    /// precedent set by `set_mcp_manager`.
    pub fn set_proxy_port(&self, port: Option<u16>) {
        if let Ok(mut guard) = self.proxy_port.write() {
            *guard = port;
        }
    }

    /// Current proxy port, if one has been attached. Read by the Bash
    /// dispatch path; threaded into [`crate::sandbox::build_with_loopback`] which
    /// turns it into the env-var bouquet on the spawned `Command`.
    pub fn proxy_port(&self) -> Option<u16> {
        self.proxy_port.read().ok().and_then(|guard| *guard)
    }

    /// Attach (or detach) the per-thread SOCKS5 proxy port. Mirrors
    /// [`Self::set_proxy_port`] — see that fn's docs for the
    /// lock-poisoning policy.
    pub fn set_socks5_port(&self, port: Option<u16>) {
        if let Ok(mut guard) = self.socks5_port.write() {
            *guard = port;
        }
    }

    /// Current SOCKS5 port, if one has been attached. Threaded into
    /// [`crate::sandbox::build_with_loopback`] which appends `ALL_PROXY` to the
    /// spawned `Command`'s env.
    pub fn socks5_port(&self) -> Option<u16> {
        self.socks5_port.read().ok().and_then(|guard| *guard)
    }

    /// Borrow the underlying read-only metadata catalog.
    ///
    /// Use this for per-call classification
    /// ([`ToolCatalog::classify_call`]) and per-tool lookups
    /// ([`ToolCatalog::get_tool`]).
    pub fn catalog(&self) -> &ToolCatalog {
        &self.catalog
    }

    /// Classify a tool using MCP annotations when available.
    ///
    /// Delegates to [`ToolCatalog::classify_tool_with_mcp`] (#1265 item 5 PR-1).
    pub fn classify_tool_with_mcp(&self, name: &str) -> ToolEffect {
        self.catalog.classify_tool_with_mcp(name)
    }

    /// Get all built-in tool names.
    /// Used by wiring tests to verify every tool is properly integrated.
    ///
    /// Delegates to [`ToolCatalog::all_builtin_tool_names`] (#1265 item 5 PR-1).
    pub fn all_builtin_tool_names(&self) -> Vec<String> {
        self.catalog.all_builtin_tool_names()
    }

    /// Check whether a tool name is known.
    ///
    /// Delegates to [`ToolCatalog::has_tool`] (#1265 item 5 PR-1).
    pub fn has_tool(&self, name: &str) -> bool {
        self.catalog.has_tool(name)
    }

    /// Get tool definitions, optionally filtered by allow/deny lists.
    ///
    /// Includes MCP tool definitions if a manager is attached.
    ///
    /// - `denied` comes first: a tool it names is never offered.
    /// - `allowed` non-empty → of the rest, only the tools it names.
    /// - Both empty → all tools.
    ///
    /// Delegates to [`ToolCatalog::get_definitions`] (#1265 item 5 PR-1).
    pub fn get_definitions(&self, allowed: &[String], denied: &[String]) -> Vec<ToolDefinition> {
        let mut defs = self.builtin_definitions(allowed, denied);
        defs.extend(self.catalog.mcp_definitions(allowed, denied));
        defs
    }

    /// The built-in tools' definitions; see
    /// [`ToolCatalog::builtin_definitions`]. A request adds the MCP
    /// servers' with [`crate::tools::catalog::mcp_request`].
    pub fn builtin_definitions(
        &self,
        allowed: &[String],
        denied: &[String],
    ) -> Vec<ToolDefinition> {
        let mut defs = self.catalog.builtin_definitions(allowed, denied);
        // Read mentions images only to a model that takes them, as Codex
        // offers `view_image` only to one; it changes only with the model,
        // so the prompt cache holds.
        if self.takes_images()
            && let Some(read) = defs.iter_mut().find(|d| d.name == "Read")
        {
            read.description.push_str(READ_IMAGES_NOTE);
        }
        defs
    }

    /// The connected MCP servers' tool definitions; see
    /// [`ToolCatalog::mcp_definitions`].
    pub fn mcp_definitions(&self, allowed: &[String], denied: &[String]) -> Vec<ToolDefinition> {
        self.catalog.mcp_definitions(allowed, denied)
    }

    /// Execute a tool by name with the given JSON arguments.
    ///
    /// Empty or whitespace-only `arguments` are treated as `{}` (no args)
    /// so that tools can fall through to their own defaults instead of
    /// surfacing a raw JSON parse error.  See #513.
    ///
    /// `sink_for_streaming` is an optional `(sink, call_id)` pair. When
    /// provided, the Bash tool streams each output line as a
    /// `ToolOutputLine` event in real-time.
    pub async fn execute(
        &self,
        name: &str,
        arguments: &str,
        sink_for_streaming: Option<(&dyn crate::engine::EngineSink, &str)>,
        // Phase E of #996: forwarded to `Bash` so that bg-shell
        // entries are tagged with the calling agent's invocation id.
        // Every other tool ignores this. Top-level callers pass `None`.
        caller_spawner: Option<u32>,
    ) -> ToolResult {
        self.execute_in(
            name,
            arguments,
            sink_for_streaming,
            caller_spawner,
            self.trust,
            CallApproval::default(),
        )
        .await
    }

    /// [`Self::execute`] in the turn's `mode`, which a thread a
    /// person answers can change between turns. A Plan turn on a registry
    /// built for another mode runs a command under Plan's sandbox policy
    /// ([`Self::policy_in`]), so the project is read-only
    /// in the kernel too, as in a headless Plan thread. `approval` is what
    /// the person allowed this call beyond the mode ([`CallApproval`]).
    pub async fn execute_in(
        &self,
        name: &str,
        arguments: &str,
        sink_for_streaming: Option<(&dyn crate::engine::EngineSink, &str)>,
        caller_spawner: Option<u32>,
        mode: crate::trust::TrustMode,
        approval: CallApproval,
    ) -> ToolResult {
        let args = match parse_arguments(arguments) {
            Ok(args) => args,
            Err(failed) => return failed,
        };

        tracing::info!(
            "Executing tool: {name} with args: [{} chars]",
            arguments.len()
        );

        let call = CallParams {
            sink: sink_for_streaming,
            caller_spawner,
            mode,
            approval,
        };
        if let Some(result) = self.execute_catalog_tool(name, &args, &call).await {
            return result;
        }

        // ----------------------------------------------------------
        // Fall-through: every built-in tool is now on the `Tool`
        // trait (PR-4 through PR-8 of #1265 item 5). The only paths
        // that reach here are MCP tool dispatch (`server__tool`
        // names) and the unknown-tool error reporter.
        //
        // Pre-#1265 the `match name { ... }` had ~16 arms ending in
        // a giant post-processing `match result { Ok|Err => ... }`
        // block that recorded Write/Edit timestamps and wrapped
        // results. All of that is now dead code (the trait fast
        // path above handles Write/Edit/Bash recording, and the
        // legacy fall-through never produces a path-tagged Ok
        // anymore). PR-9 cleanup deleted it.
        // ----------------------------------------------------------

        // The model's MCP resource tools (`ListMcpResources`, …).
        if crate::mcp::resource_tools::is_resource_tool(name) {
            return self.execute_mcp_resource_tool(name, &args).await;
        }

        // MCP tool dispatch (#662): route `server__tool` calls to
        // the appropriate MCP server.
        if crate::mcp::is_mcp_tool_name(name) {
            return self.execute_mcp_tool(name, &args).await;
        }

        unknown_tool_result(name)
    }

    /// What the model reads for a call to a tool its request didn't offer: in
    /// Claude Code's words for a tool this agent doesn't have, any name shaped
    /// like an MCP server's tool included, and as [`Self::execute`] answers
    /// for a name nothing here has, which can say what to call instead: a
    /// search tool that the shell replaces points at `Bash`, for an agent
    /// `offered` it.
    pub(crate) fn not_offered_message(&self, name: &str, offered: &[ToolDefinition]) -> String {
        let replaced = self.shell_search()
            && crate::shell_search::replaces(name)
            && crate::tool_dispatch::is_offered("Bash", offered);
        let exists = (self.has_tool(name) && !replaced)
            || crate::mcp::resource_tools::is_resource_tool(name)
            || crate::mcp::is_mcp_tool_name(name);
        if !exists {
            return unknown_tool_result(name).output;
        }
        format!(
            "Error: No such tool available: {name}. {name} is not among the tools available \
             here. Continue with the tools you have."
        )
    }

    /// Run `name` through the trait-dispatch fast path, or `None` when it
    /// isn't a catalog tool.
    async fn execute_catalog_tool(
        &self,
        name: &str,
        args: &Value,
        call: &CallParams<'_>,
    ) -> Option<ToolResult> {
        // Trait dispatch for migrated tools (#1265 item 5, PR-4..PR-N).
        //
        // Hits this fast path for any tool registered in
        // `ToolCatalog::tools`; misses fall through to the legacy
        // `match` below. The branch is taken in `O(1)` (HashMap
        // lookup) so the cost on the miss path is negligible.
        //
        // Post-execution `Write`/`Edit` recording for the
        // file-tracker stays here — it's a registry-level concern
        // (it touches `self.last_writer`) and doesn't belong on the
        // per-tool struct. Same logic the legacy `match result`
        // block below applies; centralized here so it fires for
        // both migrated and not-yet-migrated tools.
        let replaced = self.shell_search() && crate::shell_search::replaces(name);
        let tool = if replaced {
            None
        } else {
            self.catalog.get_tool(name)
        }?;
        // Trait-dispatch fast path. Reads sink + caller_spawner
        // from the call's parameters (not `None`) so trait-
        // migrated streaming tools (`Bash` from PR-6 onward)
        // still see them. The other fields come straight off
        // `self` — same shape every legacy match arm pre-#1265
        // would have read.
        // A thread a person answers may have changed mode since its
        // tools were built: a command runs under the policy of the mode
        // it runs in ([`Self::policy_in`]).
        let mode_policy = self.policy_in(call.mode);
        let policy = mode_policy.as_ref();
        // Once the person allowed the notes vault for the thread, an
        // Auto command may write there too, as Codex adds a granted
        // root to the sandbox; its `.git` stays read-only.
        let notes_vault = self.notes_vault();
        let vault_policy = notes_vault
            .as_deref()
            .filter(|_| call.approval.vault_granted && call.mode == crate::trust::TrustMode::Auto)
            .map(|vault| crate::sandbox::with_writable_vault(policy, vault));
        let vault_in_policy = vault_policy.is_some();
        let policy = vault_policy.as_ref().unwrap_or(policy);
        // Last, so that nothing above opens what is closed to the thread.
        let closed = match self.closed_folders().await {
            Ok(closed) => closed,
            Err(e) => return Some(failed(&format!("Error: {e:#}"))),
        };
        if let Some(closed) = &closed
            && let Some(refused) = refused_by(closed, name, args, &self.project_root)
        {
            return Some(failed(&format!("Error: {refused}")));
        }
        // Loaded as the thread opened, maybe through a link to such a folder.
        if let Some(closed) = &closed
            && name == "ActivateSkill"
            && let Some(skill) = args["skill_name"].as_str()
            && let Some(skill) = self.skill_registry.get(skill)
            && let Some(file) = &skill.meta.path
            && let Some(refused) = closed.refuses(&self.project_root, &file.to_string_lossy())
        {
            return Some(failed(&format!("Error: {refused}")));
        }
        let reader = match name {
            "Bash" if shell::wants_outside_sandbox(args) => Reader::Outside,
            _ if FILE_TOOLS.contains(&name) => Reader::Tool,
            _ => Reader::Command,
        };
        let closing = closed
            .as_ref()
            .map(|closed| closed.close_in(policy, reader));
        let policy = closing.as_ref().unwrap_or(policy);
        // Write and Edit write inside this call's sandbox, or, once
        // approved for a place it keeps out, in one widened for the
        // file ([`write_sandbox`]).
        let call_fs = write_sandbox::CallFileSystem {
            base: &*self.fs,
            sandbox: &self.write_sandbox,
            project_root: &self.project_root,
            policy,
            closed: closed.as_ref(),
            escalate: write_sandbox::write_escalates(
                name,
                args,
                &self.project_root,
                notes_vault.as_deref(),
                call.approval.confirmed,
                vault_in_policy,
            ),
        };
        let proxy_port = self.proxy_port();
        let socks5_port = self.socks5_port();
        // Snapshot the thread pair under one lock-acquisition
        // each, hold the `Arc<Database>` so the borrow into the
        // ctx stays valid for the duration of `tool.execute`.
        let db_arc = self.db.read().ok().and_then(|g| g.clone());
        let sid_str = self.thread_id.read().ok().and_then(|g| g.clone());
        let thread = match (db_arc.as_deref(), sid_str.as_deref()) {
            (Some(db), Some(sid)) => Some((db, sid)),
            _ => None,
        };
        let running = proxy_port
            .filter(|_| !policy.net.offline)
            .and_then(|_| self.register_network(name, args, call.sink));
        let ctx = tool_trait::ToolExecCtx {
            project_root: &self.project_root,
            notes_vault: notes_vault.as_deref(),
            vault_approved: call.approval.confirmed,
            koda_home: self.koda_home.as_deref(),
            read_cache: &self.read_cache,
            fs: &call_fs,
            caps: &self.caps,
            sink: call.sink,
            caller_spawner: call.caller_spawner,
            bg_registry: &self.bg_registry,
            trust: &call.mode,
            sandbox_policy: policy,
            proxy_port,
            socks5_port,
            thread,
            thread_archive: self.thread_archive.read().ok().and_then(|g| g.clone()),
            jobs: self
                .job_keeper()
                .map(|keeper| (keeper, self.reviews.clone())),
            thread_post: self
                .thread_post()
                .map(|post| (post, Arc::clone(&self.outbox), self.reviews.clone())),
            skill_registry: &self.skill_registry,
            web_searcher: self.web_searcher.read().ok().and_then(|g| g.clone()),
            page_reader: self.page_reader.read().ok().and_then(|g| g.clone()),
            web_search_budget: Some(&self.web_search_budget),
            known_addresses: Some(&self.known_addresses),
            max_goal_token_budget: self.max_goal_token_budget,
            takes_images: self.takes_images(),
            takes_pdfs: self.takes_pdfs(),
            shell_search: self.shell_search(),
            asking: running.as_ref().map(|running| running.asking()),
        };
        let result = match &running {
            Some(running) => watch_network(running, tool.execute(&ctx, args)).await,
            None => tool.execute(&ctx, args).await,
        };
        self.record_call(name, args, &ctx, &result).await;
        Some(result)
    }

    /// Note a sandboxed command that is about to run, which reaches the
    /// network through the proxy: the proxy asks about an unlisted host for
    /// the one command running.
    /// Every sandboxed process counts, so a question isn't put to
    /// one command when another may have made the connection; an
    /// offline one can't reach the proxy.
    fn register_network(
        &self,
        name: &str,
        args: &Value,
        sink: Option<(&dyn crate::engine::EngineSink, &str)>,
    ) -> Option<crate::network_approval::CallRegistration> {
        let sandboxed = match name {
            "Bash" => !shell::wants_outside_sandbox(args),
            "Monitor" => true,
            _ => false,
        };
        sandboxed.then(|| {
            let command = args.get("command").and_then(Value::as_str).unwrap_or("");
            self.network
                .register(sink.map_or("", |(_, id)| id), command)
        })
    }

    /// Registry-level recording after a call: who last wrote a file, and the
    /// last bash command.
    async fn record_call(
        &self,
        name: &str,
        args: &Value,
        ctx: &ToolExecCtx<'_>,
        result: &ToolResult,
    ) {
        // Post-execution registry-level recording. Lives here
        // (not on the per-tool struct) because it touches
        // registry state. Each `name == "X"` arm is a sticky
        // hook bridging until the registry exposes a generic
        // post-exec hook (out of scope for this stack).
        if result.success {
            if matches!(name, "Write" | "Edit")
                && let Some(path) = resolve_file_path_from_args(args, &self.project_root)
                && let Ok(mut guard) = self.last_writer.lock()
            {
                guard.insert(path, (name.to_string(), std::time::Instant::now()));
            }
            if matches!(name, "Write" | "Edit") {
                // Our own write must not look like a foreign change to
                // the next Edit's staleness check.
                file_tools::record_own_write(&ctx.write_scope(), args, &self.read_cache, &*self.fs)
                    .await;
            }
        }
        if name == "Bash" {
            // #804 item 7: record the most recent bash invocation
            // snippet so the validation layer can name it in staleness
            // errors. A failed command can still have changed files.
            let snippet = args["command"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(72)
                .collect::<String>();
            if !snippet.is_empty()
                && let Ok(mut guard) = self.last_bash.lock()
            {
                *guard = Some((snippet, std::time::Instant::now()));
            }
        }
    }

    /// Run one of the model's MCP resource tools.
    async fn execute_mcp_resource_tool(&self, name: &str, args: &Value) -> ToolResult {
        let Some(mgr) = self.mcp_manager() else {
            return ToolResult {
                output: "Error: no MCP servers connected.".into(),
                success: false,
                full_output: None,
                images: Vec::new(),
                exit_code: None,
            };
        };
        let result = {
            let mgr = mgr.read().await;
            crate::mcp::resource_tools::execute(&mgr, name, args).await
        };
        let (images, note) = media::mcp_images(result.images);
        ToolResult {
            output: result.output + &note,
            success: result.success,
            full_output: None,
            images,
            exit_code: None,
        }
    }

    /// Route a `server__tool` call to its MCP server.
    async fn execute_mcp_tool(&self, name: &str, args: &Value) -> ToolResult {
        if let Some(mgr) = self.mcp_manager() {
            let result = {
                let mgr = mgr.read().await;
                mgr.call_tool(name, args.clone()).await
            };
            return match result {
                Ok(answer) => {
                    let (images, note) = media::mcp_images(answer.images);
                    ToolResult {
                        output: answer.text + &note,
                        success: true,
                        full_output: None,
                        images,
                        exit_code: None,
                    }
                }
                Err(e) => ToolResult {
                    // #1232 §4: `{:#}` walks the anyhow context
                    // chain so the model sees the full cause.
                    output: format!("Error: {e:#}"),
                    success: false,
                    full_output: None,
                    images: Vec::new(),
                    exit_code: None,
                },
            };
        }
        ToolResult {
            output: format!(
                "MCP tool '{name}' not available \u{2014} \
                 no MCP servers connected."
            ),
            success: false,
            full_output: None,
            images: Vec::new(),
            exit_code: None,
        }
    }
}

/// The tools whose call names a file or folder ([`path_arg`]).
const FILE_TOOLS: [&str; 6] = ["Read", "Write", "Edit", "Grep", "Glob", "List"];

/// Why what is `closed` keeps a file tool's call from running.
fn refused_by(
    closed: &crate::closed_folders::Closed,
    name: &str,
    args: &Value,
    project_root: &Path,
) -> Option<String> {
    let path = path_arg(args).unwrap_or(".");
    match name {
        "Write" | "Edit" => closed.refuses_change(project_root, path),
        _ if FILE_TOOLS.contains(&name) => closed.refuses(project_root, path),
        _ => None,
    }
}

/// A call that failed, with what the model reads.
fn failed(output: &str) -> ToolResult {
    ToolResult {
        output: output.to_string(),
        success: false,
        full_output: None,
        images: Vec::new(),
        exit_code: None,
    }
}

/// The arguments of a tool call as JSON, or the failed result that says why not.
fn parse_arguments(arguments: &str) -> Result<Value, ToolResult> {
    let raw = arguments.trim();
    let raw = if raw.is_empty() { "{}" } else { raw };
    serde_json::from_str(raw).map_err(|e| ToolResult {
        output: format!("Invalid JSON arguments: {e}"),
        success: false,
        full_output: None,
        images: Vec::new(),
        exit_code: None,
    })
}

/// What a call brings to the registry besides the tool's name and arguments.
struct CallParams<'a> {
    sink: Option<(&'a dyn crate::engine::EngineSink, &'a str)>,
    caller_spawner: Option<u32>,
    mode: crate::trust::TrustMode,
    approval: CallApproval,
}

/// The result for a tool name nothing answers to.
fn unknown_tool_result(name: &str) -> ToolResult {
    // Detect garbled tool names (JSON blobs, very long strings)
    // — a sign the model can't do structured tool calling.
    let warning = if name.contains('{') || name.len() > 64 {
        format!(
            "Unknown tool: {name}. \
             This model appears to struggle with tool calling. \
             Consider switching to a model with native function-call support."
        )
    } else if looks_like_tool_search(name) {
        format!(
            "Unknown tool: {name}. To find MCP tools, call `{}`, spelled exactly so.",
            crate::providers::anthropic::TOOL_SEARCH_NAME
        )
    } else if let Some(instead) = crate::shell_search::instead_of(name) {
        format!("Unknown tool: {name}. It isn't available in this thread: {instead}.")
    } else {
        format!("Unknown tool: {name}")
    };
    ToolResult {
        output: format!("Error: {warning}"),
        success: false,
        full_output: None,
        images: Vec::new(),
        exit_code: None,
    }
}

/// The path a file tool's call names. Everything that shows, judges or runs the
/// call takes it from here: were `path` to win in one place and `file_path` in
/// another, the user could approve one file and have another written.
pub(crate) fn path_arg(args: &serde_json::Value) -> Option<&str> {
    args["file_path"].as_str().or_else(|| args["path"].as_str())
}

/// Extract and resolve a file path from tool call arguments.
///
/// Takes [`path_arg`], then resolves
/// relative paths against `project_root`. The result is cleaned
/// (normalized) so that `./foo/../bar.txt` and `bar.txt` resolve to
/// the same path (#474).
///
/// Uses `canonicalize()` when the file already exists (resolves symlinks),
/// falling back to `PathClean::clean()` for new files that don't exist yet.
pub(crate) fn resolve_file_path_from_args(
    args: &serde_json::Value,
    project_root: &Path,
) -> Option<PathBuf> {
    let requested = Path::new(path_arg(args)?);
    let abs_path = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        project_root.join(requested)
    };
    // Prefer canonicalize (resolves symlinks, e.g. macOS /var → /private/var)
    // but fall back to clean() for files that don't exist yet (Write creates them).
    Some(abs_path.canonicalize().unwrap_or_else(|_| abs_path.clean()))
}

/// Validate and resolve a path, preventing directory traversal.
///
/// Works for both existing and non-existing files (no `canonicalize!`).
/// Relative paths are joined to `project_root`; absolute paths must
/// still be within `project_root` **or** under an allowed tempdir
/// (`/tmp`, `/private/tmp`, `/var/tmp`, or `$TMPDIR`).
///
/// # Examples
///
/// ```
/// use koda_core::tools::safe_resolve_path;
/// use std::path::Path;
///
/// let root = Path::new("/home/user/project");
///
/// // Relative paths resolve within project
/// let p = safe_resolve_path(root, "src/main.rs").unwrap();
/// assert_eq!(p, Path::new("/home/user/project/src/main.rs"));
///
/// // Traversal is blocked
/// assert!(safe_resolve_path(root, "../../etc/passwd").is_err());
///
/// // Tempdirs are allowed (matches the kernel sandbox policy)
/// assert!(safe_resolve_path(root, "/tmp/scratch.txt").is_ok());
/// ```
pub fn safe_resolve_path(project_root: &Path, requested: &str) -> Result<PathBuf> {
    // NOTE: used only for Write / Edit.  Read-only tools call
    // resolve_path_unrestricted — see docs/src/sandbox.md for the rationale.
    let requested_path = Path::new(requested);

    // Build absolute path and normalize (removes .., . etc.)
    let resolved = if requested_path.is_absolute() {
        requested_path.to_path_buf().clean()
    } else {
        project_root.join(requested_path).clean()
    };

    // Security check: must be within project root OR an allowed tempdir.
    // Only Write / Edit / Delete are gated here — reads are unrestricted
    // (see resolve_path_unrestricted and docs/src/sandbox.md).
    //
    // The tempdir allow-list keeps in-process policy in sync with the
    // kernel sandbox (Seatbelt on macOS, bwrap on Linux), which already
    // permits writes to /tmp + cache dirs. Pre-fix this layer was the
    // outlier (#947): `bash -c 'cat > /tmp/x'` succeeded but `Write /tmp/x`
    // was rejected, blocking common scratch-file workflows.
    if !resolved.starts_with(project_root) && !is_allowed_write_root(&resolved) {
        anyhow::bail!(
            "Path {requested:?} is outside the project root ({project_root:?}) \
             and not under a writable tempdir (/tmp, /var/tmp, $TMPDIR). \
             Write, Edit, and Delete are restricted to the project directory \
             and tempdirs to prevent accidental modification of files \
             elsewhere. Tell the user: to write outside these locations, \
             restart koda from a parent directory that contains both paths."
        );
    }

    // Defense in depth: even within an allowed tempdir, never let writes
    // touch koda's own credential store. (`is_fully_denied` matches the
    // path against the credential-config denylist used by the read-only
    // tools, keeping all three perimeters — read, write, sandbox — in sync.)
    if crate::sandbox::is_fully_denied(&resolved) {
        anyhow::bail!(
            "Path {requested:?} is denied: this path contains koda's \
             internal secrets and cannot be modified by tool calls."
        );
    }

    Ok(resolved)
}

/// Returns true if `path` lives under a system tempdir that the kernel
/// sandbox (Seatbelt / bwrap) already permits writes to.
///
/// This intentionally mirrors the `(subpath "/tmp")` and
/// `(subpath "/private/tmp")` allow rules in `sandbox.rs` so the in-process
/// file tools accept the same set of paths as `bash -c 'cat > ...'`.
///
/// The check is logical (no `canonicalize`) to match `safe_resolve_path`'s
/// behaviour for non-existing files. The kernel sandbox is the real enforcer
/// at runtime; this helper is the policy-symmetry layer.
fn is_allowed_write_root(path: &Path) -> bool {
    // Hard-coded tempdir paths that the kernel sandbox always allows.
    // `/private/tmp` is macOS's realpath of `/tmp` (which is a symlink).
    const TEMPDIR_PREFIXES: &[&str] = &["/tmp", "/private/tmp", "/var/tmp"];
    if TEMPDIR_PREFIXES
        .iter()
        .any(|prefix| path.starts_with(prefix))
    {
        return true;
    }

    // Per-user $TMPDIR (macOS: /var/folders/.../T/, Linux: usually /tmp).
    // Resolved at call time so test environments overriding TMPDIR
    // are honoured. `temp_dir()` is infallible — falls back to /tmp on Unix.
    path.starts_with(std::env::temp_dir())
}

/// [`safe_resolve_path`] for a Write or Edit in `scope`. A path in the
/// notes vault (where its rules apply: [`crate::trust`]) resolves only when
/// the call was approved to write there; the approval layer asks for every
/// such call, so one that wasn't is refused here as well.
pub fn resolve_write_path(scope: &WriteScope<'_>, requested: &str) -> Result<PathBuf> {
    if let Some(vault) = scope.notes_vault {
        let requested_path = Path::new(requested);
        let resolved = if requested_path.is_absolute() {
            requested_path.to_path_buf().clean()
        } else {
            scope.project_root.join(requested_path).clean()
        };
        let through = crate::trust::resolve_through_links(&resolved);
        let root = crate::trust::resolve_through_links(scope.project_root);
        if let Some(vault) = crate::trust::vault_holding(&through, &root, Some(vault)) {
            if !scope.vault_approved {
                anyhow::bail!(
                    "Path {requested:?} is in the user's notes vault ({}). Writing \
                     there needs the user's approval, which this call didn't get.",
                    vault.display()
                );
            }
            if crate::sandbox::is_fully_denied(&resolved) {
                anyhow::bail!(
                    "Path {requested:?} is denied: this path contains koda's \
                     internal secrets and cannot be modified by tool calls."
                );
            }
            return Ok(resolved);
        }
    }
    safe_resolve_path(scope.project_root, requested)
}

/// The roots a Write or Edit in `scope` may touch:
/// [`allowed_mutation_roots`], and the notes vault once the call was
/// approved to write there.
pub fn write_roots(scope: &WriteScope<'_>) -> Vec<PathBuf> {
    let mut roots = allowed_mutation_roots(scope.project_root);
    if scope.vault_approved
        && let Some(vault) = scope.notes_vault
    {
        roots.push(vault.to_path_buf());
    }
    roots
}

/// Return the policy list of roots a mutation tool (Write/Edit/Delete) is
/// allowed to touch.
///
/// Single source of truth shared between [`safe_resolve_path`] (logical
/// check, runs first) and `koda_sandbox::fs::verify_mutation_safe`
/// (canonicalizing symlink check, runs second). When you add or remove a
/// writable root, change this function and both checks pick up the new
/// policy automatically. See #1281.
///
/// The returned roots are *not* canonicalized — that's the verifier's
/// job. Some roots (e.g. per-user `$TMPDIR` on a stripped-down container)
/// may not exist on disk; the verifier silently skips missing ones.
pub fn allowed_mutation_roots(project_root: &Path) -> Vec<PathBuf> {
    // Mirrors is_allowed_write_root + project_root. Order doesn't matter
    // for the verifier (it tries each root), but we put project_root
    // first so any error message that prints the list reads naturally.
    let mut roots = vec![
        project_root.to_path_buf(),
        PathBuf::from("/tmp"),
        PathBuf::from("/private/tmp"),
        PathBuf::from("/var/tmp"),
        std::env::temp_dir(),
    ];
    // De-dupe so canonicalize doesn't get called multiple times for the
    // same physical root on Linux where /tmp == $TMPDIR.
    roots.sort();
    roots.dedup();
    roots
}

/// Normalise a path without enforcing any scope restriction.
///
/// Low-level primitive — **tool implementations should call
/// [`resolve_read_path`] instead**, which adds the fully-denied list check
/// that keeps in-process policy in sync with the subprocess sandbox.
///
/// Relative paths are resolved against `project_root`; absolute paths are
/// cleaned in-place.  The result may point anywhere on the filesystem.
pub(crate) fn resolve_path_unrestricted(project_root: &Path, requested: &str) -> PathBuf {
    let path = Path::new(requested);
    if path.is_absolute() {
        path.to_path_buf().clean()
    } else {
        project_root.join(path).clean()
    }
}

/// Normalise a read-only path and enforce the fully-denied list.
///
/// This is the entry-point for **all read-only tools** (Read, List, Grep,
/// Glob).  It wraps `resolve_path_unrestricted` with a check against
/// `sandbox::is_fully_denied` so that the same paths blocked by the
/// subprocess sandbox (bwrap / Seatbelt) are also blocked when the model
/// accesses them through in-process tools.
///
/// Currently the only denied path is `~/.config/koda/db` — koda's own SQLite
/// database containing plaintext API keys.  Ordinary credential directories
/// (`~/.ssh`, `~/.aws`, …) are readable, matching the Bash sandbox policy.
///
/// See issue #884 for Option B (OS-level enforcement via sandboxed worker).
pub fn resolve_read_path(project_root: &Path, requested: &str) -> Result<PathBuf> {
    let resolved = resolve_path_unrestricted(project_root, requested);
    if crate::sandbox::is_fully_denied(&resolved) {
        anyhow::bail!(
            "Access to {requested:?} is denied: this path contains koda's \
             internal secrets and cannot be read by model tool calls."
        );
    }
    Ok(resolved)
}

/// Whether an unknown tool name is the model reaching for the API's tool
/// search under another spelling (`ToolSearchToolBm25`, `ToolSearch`), as
/// Haiku did once in nine runs: the error then gives the exact name.
fn looks_like_tool_search(name: &str) -> bool {
    let squashed: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    squashed.starts_with("toolsearch")
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;
    use std::path::PathBuf;

    fn root() -> PathBuf {
        PathBuf::from("/home/user/project")
    }

    // ── Phase 3b: proxy port wiring (Bash → sandbox) ─────────────────

    #[test]
    fn proxy_port_defaults_to_none() {
        // Standalone ToolRegistry (no KodaThread) starts with no port —
        // production threads overwrite this in `KodaThread::new`.
        let registry = ToolRegistry::new(root(), 100_000);
        assert_eq!(registry.proxy_port(), None);
    }

    #[test]
    fn proxy_port_round_trips_through_setter() {
        let registry = ToolRegistry::new(root(), 100_000);
        registry.set_proxy_port(Some(31415));
        assert_eq!(registry.proxy_port(), Some(31415));
    }

    // ── Phase 3d.2: SOCKS5 port wiring (Bash → sandbox) ──────────────

    #[test]
    fn socks5_port_defaults_to_none() {
        let registry = ToolRegistry::new(root(), 100_000);
        assert_eq!(registry.socks5_port(), None);
    }

    #[test]
    fn socks5_port_round_trips_through_setter() {
        let registry = ToolRegistry::new(root(), 100_000);
        registry.set_socks5_port(Some(27182));
        assert_eq!(registry.socks5_port(), Some(27182));
    }

    #[test]
    fn socks5_and_http_ports_are_independent() {
        // Setting one must not clobber the other — the two proxies are
        // spawned independently and may live or die independently.
        let registry = ToolRegistry::new(root(), 100_000);
        registry.set_proxy_port(Some(8080));
        registry.set_socks5_port(Some(1080));
        assert_eq!(registry.proxy_port(), Some(8080));
        assert_eq!(registry.socks5_port(), Some(1080));
        registry.set_proxy_port(None);
        assert_eq!(registry.socks5_port(), Some(1080));
    }

    #[test]
    fn test_relative_path_resolves_inside_root() {
        let result = safe_resolve_path(&root(), "src/main.rs").unwrap();
        assert_eq!(result, PathBuf::from("/home/user/project/src/main.rs"));
    }

    #[test]
    fn test_dot_path_resolves_to_root() {
        let result = safe_resolve_path(&root(), ".").unwrap();
        assert_eq!(result, PathBuf::from("/home/user/project"));
    }

    #[test]
    fn test_new_file_in_new_dir_resolves() {
        let result = safe_resolve_path(&root(), "src/brand_new/feature.rs").unwrap();
        assert_eq!(
            result,
            PathBuf::from("/home/user/project/src/brand_new/feature.rs")
        );
    }

    #[test]
    fn test_dotdot_traversal_blocked() {
        let result = safe_resolve_path(&root(), "../../etc/passwd");
        assert!(result.is_err());
    }

    #[test]
    fn test_dotdot_sneaky_traversal_blocked() {
        let result = safe_resolve_path(&root(), "src/../../etc/passwd");
        assert!(result.is_err());
    }

    #[test]
    fn test_absolute_path_inside_root_allowed() {
        let result = safe_resolve_path(&root(), "/home/user/project/src/lib.rs").unwrap();
        assert_eq!(result, PathBuf::from("/home/user/project/src/lib.rs"));
    }

    #[test]
    fn test_absolute_path_outside_root_blocked() {
        let result = safe_resolve_path(&root(), "/etc/shadow");
        assert!(result.is_err());
    }

    #[test]
    fn test_outside_root_error_is_actionable_for_user() {
        let err = safe_resolve_path(&root(), "../../etc/passwd").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("outside the project root"),
            "error must say 'outside the project root'; got: {msg}"
        );
        assert!(
            msg.contains("Tell the user"),
            "error must direct model to surface this to the user; got: {msg}"
        );
        // Must NOT suggest Bash — that would bypass the file-tool safety layer.
        assert!(
            !msg.contains("Bash"),
            "error must not suggest Bash as a workaround; got: {msg}"
        );
    }

    #[test]
    fn test_empty_path_resolves_to_root() {
        let result = safe_resolve_path(&root(), "").unwrap();
        assert_eq!(result, PathBuf::from("/home/user/project"));
    }

    // ── resolve_read_path ──────────────────────────────────────────────────

    #[test]
    fn read_path_allows_project_file() {
        let p = resolve_read_path(&root(), "src/lib.rs").unwrap();
        assert_eq!(p, PathBuf::from("/home/user/project/src/lib.rs"));
    }

    #[test]
    fn read_path_allows_outside_project() {
        // Reads outside the project root are intentionally unrestricted.
        let p = resolve_read_path(&root(), "/etc/hosts").unwrap();
        assert_eq!(p, PathBuf::from("/etc/hosts"));
    }

    #[test]
    fn read_path_blocks_koda_db() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home/user".into());
        let koda_db = format!("{home}/.config/koda/db/koda.db");
        let err = resolve_read_path(&root(), &koda_db).unwrap_err();
        assert!(
            err.to_string().contains("denied"),
            "expected 'denied' in error, got: {err}"
        );
    }

    // ── #947: writes to tempdirs ASCII─ART─ ─────────────────────────
    //
    // The kernel sandbox (Seatbelt / bwrap) explicitly permits writes to
    // /tmp + cache dirs.  Pre-fix, `safe_resolve_path` rejected absolute
    // paths outside `project_root`, so `bash -c 'cat > /tmp/x'` succeeded
    // but `Write /tmp/x` failed — forcing models into shell heredoc
    // workarounds that often quote-escape badly.  These tests lock in the
    // symmetry between the two perimeters.

    #[test]
    fn write_path_allows_tmp() {
        let p = safe_resolve_path(&root(), "/tmp/koda-scratch.txt").unwrap();
        assert_eq!(p, PathBuf::from("/tmp/koda-scratch.txt"));
    }

    #[test]
    fn write_path_allows_private_tmp_macos_realpath() {
        // macOS resolves /tmp → /private/tmp via a symlink. Some tools (`find`,
        // `realpath`) emit the realpath form, so absolute paths beginning
        // with /private/tmp must also be accepted.
        let p = safe_resolve_path(&root(), "/private/tmp/koda-scratch.txt").unwrap();
        assert_eq!(p, PathBuf::from("/private/tmp/koda-scratch.txt"));
    }

    #[test]
    fn write_path_allows_var_tmp() {
        let p = safe_resolve_path(&root(), "/var/tmp/koda-scratch.txt").unwrap();
        assert_eq!(p, PathBuf::from("/var/tmp/koda-scratch.txt"));
    }

    #[test]
    fn write_path_allows_per_user_tmpdir() {
        // Whatever `std::env::temp_dir()` returns on this host — macOS gives
        // /var/folders/.../T/, Linux usually /tmp.  Either way it's writable.
        let tmpdir = std::env::temp_dir();
        let target = tmpdir.join("koda-scratch.txt");
        let p = safe_resolve_path(&root(), target.to_str().unwrap()).unwrap();
        assert_eq!(p, target.clean());
    }

    #[test]
    fn write_path_blocks_etc_hosts() {
        // System config dirs stay denied — only tempdirs are added.
        let err = safe_resolve_path(&root(), "/etc/hosts").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("outside the project root"),
            "system paths must still be rejected; got: {msg}"
        );
    }

    #[test]
    fn write_path_blocks_ssh_authorized_keys() {
        // Credential dirs in $HOME stay denied — they're outside both
        // project_root and any tempdir, so the existing perimeter holds.
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home/user".into());
        let target = format!("{home}/.ssh/authorized_keys");
        assert!(
            safe_resolve_path(&root(), &target).is_err(),
            "~/.ssh writes must remain blocked"
        );
    }

    #[test]
    fn write_path_blocks_koda_db_even_via_tmp_traversal() {
        // Defense in depth: even if a model crafts a path that lands in a
        // tempdir but cleans into koda's own credential store, `is_fully_denied`
        // catches it. Constructed path: `/tmp/../<home>/.config/koda/db/x`
        // cleans to `<home>/.config/koda/db/x` — NOT a tempdir, NOT project,
        // hits the standard "outside the project root" path. So this is
        // already covered by the primary check; this test pins it down.
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home/user".into());
        let target = format!("/tmp/../{home}/.config/koda/db/koda.db");
        assert!(
            safe_resolve_path(&root(), &target).is_err(),
            "traversal out of /tmp must not bypass the gate"
        );
    }

    #[test]
    fn write_path_traversal_inside_tmp_stays_in_tmp() {
        // /tmp/foo/../bar cleans to /tmp/bar — still in /tmp, still allowed.
        let p = safe_resolve_path(&root(), "/tmp/foo/../bar").unwrap();
        assert_eq!(p, PathBuf::from("/tmp/bar"));
    }

    // ── #1077 Phase A: TodoWrite event-emission contract ─────────
    //
    // The dispatch arm in `execute()` must:
    // 1. emit `EngineEvent::TodoUpdate` with structured items+diff on
    //    accepted writes that change the persisted list;
    // 2. emit nothing on the dedup-nudge path (empty diff);
    // 3. always return the model-facing message string regardless.
    //
    // These are the contract a future TUI renderer will rely on.
    // The model owns the list and the engine only surfaces its
    // transitions, so think twice before loosening any of them — the
    // suppression rule in particular is load-bearing for not
    // spamming clients on idempotent rewrites.

    async fn registry_with_thread() -> (
        ToolRegistry,
        tempfile::TempDir,
        std::sync::Arc<koda_state::db::Database>,
        String,
    ) {
        use koda_state::thread_store::ThreadStore;
        let dir = tempfile::TempDir::new().unwrap();
        let db = std::sync::Arc::new(
            koda_state::db::Database::open(&dir.path().join("test.db"))
                .await
                .unwrap(),
        );
        let sid = db.create_thread("koda", dir.path()).await.unwrap();
        let registry = ToolRegistry::new(dir.path().to_path_buf(), 100_000);
        // Wire DB + thread id the same way KodaThread::new does.
        *registry.db.write().unwrap() = Some(db.clone());
        *registry.thread_id.write().unwrap() = Some(sid.clone());
        (registry, dir, db, sid)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn todo_write_emits_todo_update_event_on_first_write() {
        let (registry, _dir, _db, _sid) = registry_with_thread().await;
        let sink = crate::engine::sink::TestSink::new();
        let result = registry
            .execute(
                "TodoWrite",
                r#"{"todos":[{"content":"Add tests","status":"pending","priority":"high"}]}"#,
                Some((&sink, "call-1")),
                None,
            )
            .await;
        assert!(result.success, "first write must succeed: {result:?}");
        assert_eq!(sink.len(), 1, "first write must emit exactly one event");
        match &sink.events()[0] {
            crate::engine::EngineEvent::TodoUpdate { items, diff } => {
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].content, "Add tests");
                assert_eq!(diff.added.len(), 1, "first write → everything in added");
                assert!(diff.changed.is_empty());
                assert!(diff.removed.is_empty());
            }
            other => panic!("expected TodoUpdate, got {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn todo_write_suppresses_event_on_unchanged_rewrite() {
        let (registry, _dir, _db, _sid) = registry_with_thread().await;
        let payload = r#"{"todos":[{"content":"A","status":"pending","priority":"high"}]}"#;

        // First write: should emit.
        let sink1 = crate::engine::sink::TestSink::new();
        registry
            .execute("TodoWrite", payload, Some((&sink1, "c1")), None)
            .await;
        assert_eq!(sink1.len(), 1);

        // Identical second write: must NOT emit. The dedup-nudge
        // message goes back to the model, but clients see nothing.
        let sink2 = crate::engine::sink::TestSink::new();
        let result2 = registry
            .execute("TodoWrite", payload, Some((&sink2, "c2")), None)
            .await;
        assert!(result2.success);
        assert!(
            result2.output.contains("unchanged"),
            "model-facing message must still nudge: {}",
            result2.output
        );
        assert_eq!(
            sink2.len(),
            0,
            "unchanged rewrite must NOT emit a TodoUpdate event"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn todo_write_returns_model_message_even_without_sink() {
        // Production paths sometimes call `execute` with `None` for
        // the sink (top-level tool runs that aren't streaming). Must
        // still succeed and return the formatted message.
        let (registry, _dir, _db, _sid) = registry_with_thread().await;
        let result = registry
            .execute(
                "TodoWrite",
                r#"{"todos":[{"content":"X","status":"pending","priority":"low"}]}"#,
                None,
                None,
            )
            .await;
        assert!(result.success);
        assert!(result.output.contains("0/1 done"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn todo_write_rejects_two_in_progress_at_dispatch() {
        // Engine-enforced single-in-progress: must surface as a
        // failed ToolResult, not a successful one with a warning.
        // Models notice failures more reliably than warnings.
        let (registry, _dir, _db, _sid) = registry_with_thread().await;
        let sink = crate::engine::sink::TestSink::new();
        let result = registry
            .execute(
                "TodoWrite",
                r#"{"todos":[
                    {"content":"A","status":"in_progress","priority":"high"},
                    {"content":"B","status":"in_progress","priority":"medium"}
                ]}"#,
                Some((&sink, "c1")),
                None,
            )
            .await;
        assert!(
            !result.success,
            "two in_progress must produce a failed ToolResult"
        );
        assert!(
            result.output.contains("Only one task"),
            "failure message must explain the rule: {}",
            result.output
        );
        assert_eq!(sink.len(), 0, "failed validation must not emit an event");
    }

    // ── Stale-file check vs. Koda's own writes ───────────────────────
    //
    // Measured 2026-10-28: after a successful Edit, the next Edit on the
    // same file was rejected as "modified on disk since you last read it
    // (last written by Edit …)", and only a full Read cleared it.

    /// A Write or Edit lands in the notes vault only when the call was
    /// approved; the project and temp rules are unchanged, and a project
    /// that is the vault, or a folder in it, writes there as usual.
    #[test]
    fn the_vault_is_writable_only_to_an_approved_call() {
        let home = tempfile::tempdir().unwrap();
        let vault = home.path().join("notes").canonicalize_or_create();
        let project = home.path().join("code").canonicalize_or_create();
        let note = vault.join("a.md");
        let note = note.to_str().unwrap();
        fn scope<'a>(root: &'a Path, vault: &'a Path, approved: bool) -> WriteScope<'a> {
            WriteScope {
                project_root: root,
                notes_vault: Some(vault),
                vault_approved: approved,
            }
        }
        let err = resolve_write_path(&scope(&project, &vault, false), note).unwrap_err();
        assert!(
            err.to_string().contains("needs the user's approval"),
            "{err}"
        );
        assert_eq!(
            resolve_write_path(&scope(&project, &vault, true), note).unwrap(),
            Path::new(note)
        );
        // Approval to write the vault isn't approval to write elsewhere.
        // (Not a temp directory, which every call may write.)
        assert!(resolve_write_path(&scope(&project, &vault, true), "/elsewhere/a.md").is_err());
        // The project's own files don't need it; in the vault, its rules.
        assert!(resolve_write_path(&scope(&project, &vault, false), "src/lib.rs").is_ok());
        assert!(resolve_write_path(&scope(&vault, &vault, false), note).is_ok());
        // The symlink check gets the vault as a root only once approved.
        assert!(!write_roots(&scope(&project, &vault, false)).contains(&vault));
        assert!(write_roots(&scope(&project, &vault, true)).contains(&vault));
    }

    /// Through the registry, as the dispatcher runs it: an unapproved
    /// Write to the vault is refused, an approved one lands, and the next
    /// Edit of it isn't taken for a foreign change.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_approved_write_lands_in_the_vault_and_can_be_edited() {
        let home = tempfile::tempdir().unwrap();
        let vault = home.path().join("notes").canonicalize_or_create();
        let project = home.path().join("code").canonicalize_or_create();
        let registry = ToolRegistry::new(project, 100_000);
        registry.set_notes_vault(Some(vault.clone()));
        let note = vault.join("a.md");
        let registry = &registry;
        let run = |name: &'static str, args: String, confirmed: bool| async move {
            registry
                .execute_in(
                    name,
                    &args,
                    None,
                    None,
                    crate::trust::TrustMode::Auto,
                    CallApproval {
                        confirmed,
                        vault_granted: false,
                    },
                )
                .await
        };
        let write = json!({"file_path": note, "content": "one\n"}).to_string();
        let refused = run("Write", write.clone(), false).await;
        assert!(
            !refused.success && refused.output.contains("approval"),
            "{}",
            refused.output
        );
        assert!(!note.exists());
        let written = run("Write", write, true).await;
        assert!(written.success, "{}", written.output);
        let edited = run(
            "Edit",
            edit_json(note.to_str().unwrap(), "one", "two"),
            true,
        )
        .await;
        assert!(edited.success, "{}", edited.output);
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "two\n");
    }

    trait CanonicalizeOrCreate {
        fn canonicalize_or_create(&self) -> PathBuf;
    }

    impl CanonicalizeOrCreate for PathBuf {
        fn canonicalize_or_create(&self) -> PathBuf {
            std::fs::create_dir_all(self).unwrap();
            self.canonicalize().unwrap()
        }
    }

    fn edit_json(file: &str, old: &str, new: &str) -> String {
        json!({
            "file_path": file,
            "old_str": old, "new_str": new
        })
        .to_string()
    }

    /// Pre-flight validation as the dispatcher runs it before an Edit.
    async fn edit_preflight(
        registry: &ToolRegistry,
        file: &str,
        old: &str,
        new: &str,
    ) -> Option<String> {
        let args: Value = serde_json::from_str(&edit_json(file, old, new)).unwrap();
        validate::validate_with_registry(registry, "Edit", &args, &registry.project_root).await
    }

    /// Read v2: an image file comes back as an image for a model that takes
    /// images, scaled to the limit, and Read's description says so; for a
    /// model that doesn't, Read refuses and says why.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn read_returns_an_image_to_a_model_that_takes_images() {
        let dir = tempfile::TempDir::new().unwrap();
        let shot = image::RgbImage::from_pixel(2000, 1000, image::Rgb([220, 20, 20]));
        shot.save(dir.path().join("shot.png")).unwrap();
        let registry = ToolRegistry::new(dir.path().to_path_buf(), 100_000);
        let read = || registry.execute("Read", r#"{"file_path":"shot.png"}"#, None, None);
        let note = |registry: &ToolRegistry| {
            registry
                .get_definitions(&[], &[])
                .into_iter()
                .find(|d| d.name == "Read")
                .unwrap()
                .description
                .contains(READ_IMAGES_NOTE)
        };

        let refused = read().await;
        assert!(!refused.success);
        assert!(
            refused.output.contains("doesn't take images"),
            "{}",
            refused.output
        );
        assert!(refused.images.is_empty());
        assert!(!note(&registry));

        registry.set_takes_images(true);
        let seen = read().await;
        assert!(seen.success, "{}", seen.output);
        assert_eq!(
            seen.output,
            "shot.png: an image, 1568×784, scaled from 2000×1000."
        );
        assert_eq!(seen.images.len(), 1);
        assert_eq!(seen.images[0].media_type, "image/png");
        assert!(note(&registry));
    }

    /// Read v2: a notebook read whole comes back as its cells and outputs,
    /// with an output image as an image for a model that takes images; a
    /// line range gives its JSON, which an Edit after the whole read
    /// matches.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn read_shows_a_notebook_as_its_cells() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(4, 4, image::Rgb([20, 20, 220]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let encoded =
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png.into_inner());
        let notebook = serde_json::json!({
            "nbformat": 4, "nbformat_minor": 5, "metadata": {},
            "cells": [
                {"cell_type": "code", "id": "a", "execution_count": 1, "metadata": {},
                 "source": ["x = 41\n", "x + 1"],
                 "outputs": [{"output_type": "execute_result", "execution_count": 1,
                              "metadata": {}, "data": {"text/plain": ["42"]}}]},
                {"cell_type": "code", "id": "b", "execution_count": 2, "metadata": {},
                 "source": "plot()",
                 "outputs": [{"output_type": "display_data", "metadata": {},
                              "data": {"image/png": encoded}}]}
            ]
        });
        std::fs::write(
            dir.path().join("nb.ipynb"),
            serde_json::to_string_pretty(&notebook).unwrap(),
        )
        .unwrap();
        let registry = ToolRegistry::new(dir.path().to_path_buf(), 100_000);
        let read = |args: &'static str| registry.execute("Read", args, None, None);

        let text_only = read(r#"{"file_path":"nb.ipynb"}"#).await;
        assert!(text_only.success, "{}", text_only.output);
        assert!(
            text_only
                .output
                .contains("x = 41\nx + 1\n<output type=\"result\">\n42\n")
        );
        assert!(text_only.output.contains("this model doesn't take images"));
        assert!(text_only.images.is_empty());

        registry.set_takes_images(true);
        let seen = read(r#"{"file_path":"nb.ipynb"}"#).await;
        assert!(seen.success, "{}", seen.output);
        assert_eq!(seen.images.len(), 1, "{}", seen.output);
        assert!(
            seen.output.contains("image 1 of this read, 4×4"),
            "{}",
            seen.output
        );

        let json = read(r#"{"file_path":"nb.ipynb","start_line":1,"num_lines":3}"#).await;
        assert!(json.output.contains("\"cells\": ["), "{}", json.output);

        // The whole read counts as a read for Edit, which matches the JSON.
        let edit = registry
            .execute(
                "Edit",
                &edit_json("nb.ipynb", "x = 41", "x = 1"),
                None,
                None,
            )
            .await;
        assert!(edit.success, "{edit:?}");
    }

    /// A notebook whose cells come to more than one read returns is refused
    /// with how to read part of it, as Claude Code's Read refuses one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn read_refuses_a_notebook_too_large_for_one_result() {
        let dir = tempfile::TempDir::new().unwrap();
        let cells: Vec<Value> = (0..40)
            .map(|i| serde_json::json!({"cell_type": "markdown", "source": format!("{i} {}", "word ".repeat(2000))}))
            .collect();
        std::fs::write(
            dir.path().join("big.ipynb"),
            serde_json::to_string(&serde_json::json!({"nbformat": 4, "cells": cells})).unwrap(),
        )
        .unwrap();
        let registry = ToolRegistry::new(dir.path().to_path_buf(), 100_000);
        let result = registry
            .execute("Read", r#"{"file_path":"big.ipynb"}"#, None, None)
            .await;
        assert!(!result.success);
        assert!(
            result.output.contains("jq '.cells[0:20]' big.ipynb"),
            "{}",
            result.output
        );
    }

    /// Read v2: a short PDF goes whole to a model that takes PDFs, as page
    /// images to one that takes only images, and as its text to a text-only
    /// one; a long one needs `pages`. Skips without poppler, which CI's
    /// macOS runners lack.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn read_returns_a_pdf_as_the_model_takes_it() {
        if !pdf::tests::has_poppler() {
            eprintln!("poppler not installed; skipping");
            return;
        }
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("short.pdf"),
            pdf::tests::sample_pdf(2, "short end"),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("long.pdf"),
            pdf::tests::sample_pdf(14, "the answer is 42"),
        )
        .unwrap();
        let registry = ToolRegistry::new(dir.path().to_path_buf(), 100_000);
        let read = |args: &'static str| registry.execute("Read", args, None, None);

        // Text only.
        let text = read(r#"{"file_path":"short.pdf"}"#).await;
        assert!(text.success, "{}", text.output);
        assert!(text.images.is_empty());
        assert!(
            text.output
                .starts_with("short.pdf: pages 1-2 of 2 pages, as text."),
            "{}",
            text.output
        );
        assert!(
            text.output.contains("--- page 2 ---") && text.output.contains("short end"),
            "{}",
            text.output
        );

        let long = read(r#"{"file_path":"long.pdf"}"#).await;
        assert!(!long.success);
        assert!(long.output.contains("a PDF of 14 pages"), "{}", long.output);
        let page = read(r#"{"file_path":"long.pdf","pages":"14"}"#).await;
        assert!(page.success, "{}", page.output);
        assert!(page.output.contains("the answer is 42"), "{}", page.output);
        let past = read(r#"{"file_path":"long.pdf","pages":"15-16"}"#).await;
        assert!(past.output.contains("has 14 pages"), "{}", past.output);

        // Images only: page images.
        registry.set_takes_images(true);
        let pages = read(r#"{"file_path":"long.pdf","pages":"13-14"}"#).await;
        assert!(pages.success, "{}", pages.output);
        assert_eq!(pages.images.len(), 2);
        assert!(pages.images.iter().all(|i| i.media_type == "image/png"));
        assert!(
            pages
                .output
                .starts_with("long.pdf: pages 13-14 of 14 pages, as images"),
            "{}",
            pages.output
        );
        let short = read(r#"{"file_path":"short.pdf"}"#).await;
        assert_eq!(short.images.len(), 2, "{}", short.output);

        // PDFs: a short one whole; a range still as page images.
        registry.set_takes_pdfs(true);
        let whole = read(r#"{"file_path":"short.pdf"}"#).await;
        assert!(whole.success, "{}", whole.output);
        assert_eq!(whole.output, "short.pdf: a PDF, 2 pages.");
        assert_eq!(whole.images.len(), 1);
        assert_eq!(whole.images[0].media_type, crate::providers::PDF_MEDIA_TYPE);
        let ranged = read(r#"{"file_path":"long.pdf","pages":"1-3"}"#).await;
        assert_eq!(ranged.images.len(), 3, "{}", ranged.output);
        assert!(ranged.images.iter().all(|i| i.media_type == "image/png"));
    }

    /// A registry over a temp dir holding `f.txt`, already fully read.
    async fn registry_after_full_read(content: &str) -> (ToolRegistry, tempfile::TempDir) {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join("f.txt"), content).unwrap();
        let registry = ToolRegistry::new(dir.path().to_path_buf(), 100_000);
        let read = registry
            .execute("Read", r#"{"file_path":"f.txt"}"#, None, None)
            .await;
        assert!(read.success, "{read:?}");
        // Filesystem mtimes can be coarse; make sure later writes get a new one.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        (registry, dir)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn edit_after_own_edit_is_not_stale() {
        let (registry, dir) = registry_after_full_read("one\ntwo\nthree\n").await;
        let first = registry
            .execute("Edit", &edit_json("f.txt", "one", "1"), None, None)
            .await;
        assert!(first.success, "{first:?}");

        assert_eq!(edit_preflight(&registry, "f.txt", "two", "2").await, None);
        let second = registry
            .execute("Edit", &edit_json("f.txt", "two", "2"), None, None)
            .await;
        assert!(second.success, "{second:?}");

        // A third in a row, as the 25-Edit eval run did.
        assert_eq!(edit_preflight(&registry, "f.txt", "three", "3").await, None);
        let third = registry
            .execute("Edit", &edit_json("f.txt", "three", "3"), None, None)
            .await;
        assert!(third.success, "{third:?}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("f.txt")).unwrap(),
            "1\n2\n3\n"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn edit_after_own_write_is_not_stale() {
        let (registry, dir) = registry_after_full_read("one\ntwo\n").await;
        let write = registry
            .execute(
                "Write",
                r#"{"file_path":"f.txt","content":"alpha\nbeta\n","overwrite":true}"#,
                None,
                None,
            )
            .await;
        assert!(write.success, "{write:?}");

        assert_eq!(
            edit_preflight(&registry, "f.txt", "beta", "BETA").await,
            None
        );
        let edit = registry
            .execute("Edit", &edit_json("f.txt", "beta", "BETA"), None, None)
            .await;
        assert!(edit.success, "{edit:?}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("f.txt")).unwrap(),
            "alpha\nBETA\n"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ranged_read_after_own_edit_leaves_next_edit_allowed() {
        let (registry, _dir) = registry_after_full_read("one\ntwo\nthree\n").await;
        let first = registry
            .execute("Edit", &edit_json("f.txt", "one", "1"), None, None)
            .await;
        assert!(first.success, "{first:?}");
        let ranged = registry
            .execute(
                "Read",
                r#"{"file_path":"f.txt","start_line":2,"num_lines":1}"#,
                None,
                None,
            )
            .await;
        assert!(ranged.success, "{ranged:?}");
        assert_eq!(edit_preflight(&registry, "f.txt", "three", "3").await, None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn full_read_after_own_edit_returns_the_file() {
        let (registry, _dir) = registry_after_full_read("one\ntwo\n").await;
        let edit = registry
            .execute("Edit", &edit_json("f.txt", "one", "ONE"), None, None)
            .await;
        assert!(edit.success, "{edit:?}");
        let read = registry
            .execute("Read", r#"{"file_path":"f.txt"}"#, None, None)
            .await;
        assert!(read.success && read.output.contains("ONE"), "{read:?}");
    }

    /// A Plan turn in a thread built for Auto, as after `/plan` in the
    /// TUI, runs a command with the project read-only in the kernel
    /// sandbox, as a headless Plan thread does; an Auto turn can write.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_plan_turn_s_command_cant_write_to_the_project() {
        if !crate::sandbox::is_available() {
            koda_sandbox::skip_test(format_args!("needs the kernel sandbox"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let registry =
            ToolRegistry::with_trust(root.clone(), 128_000, crate::trust::TrustMode::Auto);
        let write =
            |name: &str| serde_json::json!({ "command": format!("touch {name}") }).to_string();
        let run = |args: String, mode| {
            let registry = &registry;
            async move {
                registry
                    .execute_in("Bash", &args, None, None, mode, CallApproval::default())
                    .await
            }
        };
        let planned = run(write("planned"), crate::trust::TrustMode::Plan).await;
        assert!(!planned.success, "{planned:?}");
        assert!(
            planned.output.contains("Operation not permitted")
                || planned.output.contains("Read-only"),
            "{planned:?}"
        );
        assert!(
            !root.join("planned").exists(),
            "a Plan turn wrote to the project"
        );
        let safe = run(write("made"), crate::trust::TrustMode::Auto).await;
        assert!(
            root.join("made").exists(),
            "a Safe turn couldn't write: {safe:?}"
        );
    }

    /// The main thread's commands run with `.git` read-only, as a
    /// sub-agent's do, and a thread started in Plan can write once it's in
    /// Auto.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_runs_under_its_turn_s_mode() {
        if !crate::sandbox::is_available() {
            koda_sandbox::skip_test(format_args!("needs the kernel sandbox"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join(".git/refs")).unwrap();
        let run = |trust, command: &str| {
            let registry = ToolRegistry::with_trust(root.clone(), 128_000, trust);
            let args = serde_json::json!({ "command": command }).to_string();
            async move {
                registry
                    .execute_in(
                        "Bash",
                        &args,
                        None,
                        None,
                        crate::trust::TrustMode::Auto,
                        CallApproval::default(),
                    )
                    .await
            }
        };
        let git = run(crate::trust::TrustMode::Auto, "touch .git/refs/x").await;
        assert!(!git.success, "{git:?}");
        assert!(
            !root.join(".git/refs/x").exists(),
            "an Auto command wrote to .git"
        );

        let made = run(crate::trust::TrustMode::Plan, "touch made").await;
        assert!(made.success, "{made:?}");
        assert!(
            root.join("made").exists(),
            "a Plan-built thread couldn't write in Auto"
        );
    }

    /// `[sandbox] allow_local_binding` is the thread's, so a command run
    /// in another mode than the thread's tools were built for keeps it: a
    /// thread opened in Plan and switched to Auto, or the reverse. The
    /// mode's policy was built afresh, and since local ports became the
    /// thread's setting it always said no.
    #[test]
    fn a_command_in_another_mode_keeps_the_threads_local_ports() {
        use crate::trust::TrustMode::{Auto, Plan};
        let dir = tempfile::tempdir().unwrap();
        for (built, run) in [(Plan, Auto), (Auto, Plan)] {
            for allow in [true, false] {
                let mut registry = ToolRegistry::with_trust(dir.path().into(), 128_000, built);
                registry.set_local_binding(allow);
                assert_eq!(
                    registry.policy_in(run).net.allow_local_binding,
                    allow,
                    "built for {built}, run in {run}, allow_local_binding = {allow}"
                );
            }
        }
    }

    /// A sub-agent's registry, built for Plan over an Auto parent's policy,
    /// keeps the project read-only for a command run in Auto: its composed
    /// policy is the most any mode gets. A command in another mode than the
    /// registry's used to take a fresh policy for that mode, which dropped
    /// the composed read-only, offline policy and the parent's denies.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_sub_agents_policy_isnt_widened_by_the_mode() {
        if !crate::sandbox::is_available() {
            koda_sandbox::skip_test(format_args!("needs the kernel sandbox"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let parent = crate::sandbox::policy_for_agent(crate::trust::TrustMode::Auto, &root);
        let composed =
            crate::sandbox::compose_child_policy(&parent, crate::trust::TrustMode::Plan, &root);
        let registry =
            ToolRegistry::with_trust(root.clone(), 128_000, crate::trust::TrustMode::Plan)
                .with_sandbox_policy(composed.clone());
        assert_eq!(
            *registry.policy_in(crate::trust::TrustMode::Auto),
            composed,
            "an Auto command widened the sub-agent's policy"
        );
        let args = serde_json::json!({ "command": "touch made" }).to_string();
        let made = registry
            .execute_in(
                "Bash",
                &args,
                None,
                None,
                crate::trust::TrustMode::Auto,
                CallApproval::default(),
            )
            .await;
        assert!(!made.success, "{made:?}");
        assert!(
            made.output.contains("Operation not permitted") || made.output.contains("Read-only"),
            "{made:?}"
        );
        assert!(
            !root.join("made").exists(),
            "a Plan sub-agent's command wrote"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_bash_command_is_still_named_in_a_stale_edit() {
        let (registry, _dir) = registry_after_full_read("one\ntwo\n").await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        // The command changes the file, then exits non-zero.
        let command = "printf 'ONE\\ntwo\\n' > f.txt; exit 3";
        let args = serde_json::json!({ "command": command }).to_string();
        let bash = registry.execute("Bash", &args, None, None).await;
        assert!(!bash.success, "{bash:?}");

        let err = edit_preflight(&registry, "f.txt", "two", "2")
            .await
            .unwrap();
        assert!(err.contains("modified on disk"), "{err}");
        assert!(err.contains("Bash ran") && err.contains("exit 3"), "{err}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn outside_change_after_own_edit_is_still_rejected_with_bash_hint() {
        let (registry, dir) = registry_after_full_read("one\ntwo\nthree\n").await;
        let first = registry
            .execute("Edit", &edit_json("f.txt", "one", "1"), None, None)
            .await;
        assert!(first.success, "{first:?}");

        // A shell command rewrites the file, as `cargo fmt` or sed would.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        std::fs::write(dir.path().join("f.txt"), "1\nTWO\nthree\n").unwrap();
        *registry.last_bash_cache().lock().unwrap() = Some((
            "sed -i s/two/TWO/ f.txt".to_string(),
            std::time::Instant::now(),
        ));

        let err = edit_preflight(&registry, "f.txt", "three", "3")
            .await
            .unwrap();
        assert!(err.contains("modified on disk"), "{err}");
        // The Bash call is newer than Koda's own Edit, so it gets the blame.
        assert!(err.contains("Bash ran") && err.contains("sed -i"), "{err}");

        // The execution-time hash check backs the pre-flight up.
        let edit = registry
            .execute("Edit", &edit_json("f.txt", "three", "3"), None, None)
            .await;
        assert!(
            !edit.success && edit.output.contains("changed on disk"),
            "{edit:?}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("f.txt")).unwrap(),
            "1\nTWO\nthree\n"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ranged_read_does_not_clear_an_outside_change() {
        let (registry, dir) = registry_after_full_read("one\ntwo\nthree\n").await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        std::fs::write(dir.path().join("f.txt"), "one\nTWO\nthree\n").unwrap();
        let ranged = registry
            .execute(
                "Read",
                r#"{"file_path":"f.txt","start_line":1,"num_lines":1}"#,
                None,
                None,
            )
            .await;
        assert!(ranged.success, "{ranged:?}");
        let err = edit_preflight(&registry, "f.txt", "three", "3")
            .await
            .unwrap();
        assert!(err.contains("modified on disk"), "{err}");
        assert!(err.contains("the whole file"), "{err}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mtime_only_change_is_not_stale() {
        // Same bytes, new mtime (touch, a formatter finding nothing to do).
        let (registry, dir) = registry_after_full_read("one\ntwo\n").await;
        std::fs::write(dir.path().join("f.txt"), "one\ntwo\n").unwrap();
        assert_eq!(edit_preflight(&registry, "f.txt", "two", "2").await, None);
    }
}

// ── Tool action descriptions ──────────────────────────────────

/// Opens the approval detail of a Bash call that asks to run outside the
/// sandbox: the protocol's [`koda_protocol::item::OUTSIDE_SANDBOX_TAG`].
pub use koda_protocol::item::OUTSIDE_SANDBOX_TAG;

/// The command a `Bash` approval is about, as fields a client
/// can lay out, as Codex's command approval sends `command`, `cwd` and
/// `reason`. The approval's `detail` says the same in a line.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ApprovalCommand {
    /// The command line.
    pub command: String,
    /// The folder it runs in.
    pub cwd: std::path::PathBuf,
    /// What the user is asked, when the model said: a `Bash` call's
    /// `question`.
    #[serde(default)]
    pub question: Option<String>,
    /// Why the model wants it run, when it said: a `Bash` call's `reason`.
    pub reason: Option<String>,
    /// What Koda reads in the command itself.
    #[serde(default)]
    pub reading: Option<koda_protocol::item::CommandReading>,
    /// Whether it asks to run outside the sandbox. Koda's own: Codex asks
    /// for more than the sandbox gives with `additionalPermissions`.
    pub outside_sandbox: bool,
    /// Whether it runs in the background.
    pub background: bool,
    /// What a yes that lasts would cover, for a command leaving the
    /// sandbox, as a prompt names it ([`crate::trust::offer`]).
    pub session_commands: Option<Vec<String>>,
    /// The repository such a yes can be kept for, by its folder.
    #[serde(default)]
    pub repository: Option<std::path::PathBuf>,
}

/// What Koda reads in `command` for its approval prompt. `outside` is whether
/// it leaves the sandbox, `said` the model's own words for it.
pub fn command_reading(
    command: &str,
    outside: bool,
    said: &str,
) -> koda_protocol::item::CommandReading {
    use koda_command::reading::Tone;
    use koda_protocol::item::{CommandReading, CommandReadingLine, CommandReadingTone};
    let home = std::env::var("HOME").ok();
    let reading = koda_command::reading::read(command, home.as_deref());
    CommandReading {
        lines: reading
            .lines(crate::sandbox::place(outside), said)
            .into_iter()
            .map(|line| CommandReadingLine {
                tone: match line.tone {
                    Tone::Warning => CommandReadingTone::Warning,
                    Tone::Plain => CommandReadingTone::Plain,
                    Tone::Clear => CommandReadingTone::Clear,
                },
                text: line.text,
            })
            .collect(),
        yes: reading.yes().to_string(),
        leave_out: reading.can_leave_out_sudo().then(|| "sudo".to_string()),
        steps: reading.steps,
    }
}

/// [`ApprovalCommand`] for a call of `tool_name` run in `cwd`; `None` for
/// a tool that runs no command.
pub fn approval_command(
    tool_name: &str,
    args: &serde_json::Value,
    cwd: &std::path::Path,
) -> Option<ApprovalCommand> {
    let text = |key: &str| {
        args.get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let (command, reason, outside_sandbox, background) = match tool_name {
        "Bash" => (
            text("command").or_else(|| text("cmd"))?,
            text("reason"),
            shell::wants_outside_sandbox(args),
            args.get("background")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        ),
        _ => return None,
    };
    let offer = outside_sandbox
        .then(|| crate::trust::offer(args, cwd))
        .flatten();
    let session_commands = offer.as_ref().map(|offer| {
        let shown = crate::trust::ThreadCommand::shown;
        offer.commands.iter().map(shown).collect()
    });
    let question = text("question");
    let said = [question.as_deref(), reason.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    Some(ApprovalCommand {
        reading: Some(command_reading(&command, outside_sandbox, &said)),
        question,
        repository: offer.and_then(|offer| offer.repository),
        command,
        cwd: cwd.to_path_buf(),
        reason,
        outside_sandbox,
        background,
        session_commands,
    })
}

/// Generate a human-readable description of a tool action for approval prompts.
pub fn describe_action(tool_name: &str, args: &serde_json::Value) -> String {
    match tool_name {
        "Bash" => {
            let cmd = args
                .get("command")
                .or(args.get("cmd"))
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let bg = args
                .get("background")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let cmd = if bg {
                format!("[bg] {cmd}")
            } else {
                cmd.to_string()
            };
            if shell::wants_outside_sandbox(args) {
                let reason = args
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                    .unwrap_or("no reason given");
                format!("{OUTSIDE_SANDBOX_TAG} {cmd} \u{2014} {reason}")
            } else {
                cmd
            }
        }
        "WriteStdin" => write_stdin::describe(args),
        // In full it is said by [`thread_messages::in_words`].
        thread_messages::START_THREAD | thread_messages::MESSAGE_THREAD => format!(
            "{}: {}",
            args["title"]
                .as_str()
                .or(args["thread"].as_str())
                .unwrap_or("?"),
            args["message"].as_str().unwrap_or("?")
        ),
        // In full it is said by what keeps the jobs ([`jobs::JobKeeper`]).
        jobs::NAME => format!(
            "Scheduled jobs: {}",
            args["action"].as_str().unwrap_or("change")
        ),
        "Monitor" => {
            let what = args
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("?");
            format!("Monitor {what}: {cmd}")
        }
        "TaskStop" => {
            let id = args
                .get("task_id")
                .or(args.get("shell_id"))
                .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
                .unwrap_or_else(|| "?".to_string());
            format!("Stop background task {id}")
        }
        "Write" => {
            let path = path_arg(args).unwrap_or("?");
            let overwrite = args
                .get("overwrite")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if overwrite {
                format!("Overwrite file: {path}")
            } else {
                format!("Create file: {path}")
            }
        }
        "Edit" => {
            let path = path_arg(args).unwrap_or("?");
            format!("Edit file: {path}")
        }
        "WebFetch" => {
            let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("?");
            format!("Fetch URL: {url}")
        }
        "WebSearch" => {
            let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("?");
            format!("Web search: {q}")
        }
        "TodoWrite" => {
            let n = args
                .get("todos")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            format!("Update todo list ({n} tasks)")
        }
        _ => format!("Execute: {tool_name}"),
    }
}

#[cfg(test)]
mod describe_action_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_describe_bash() {
        let desc = describe_action("Bash", &json!({"command": "cargo build"}));
        assert!(desc.contains("cargo build"));
    }

    #[test]
    fn an_approval_names_its_command_folder_and_reason_as_fields() {
        let cwd = std::path::Path::new("/work/app");
        let bash = approval_command(
            "Bash",
            &json!({"command": "git push", "outside_sandbox": true, "reason": " Push over SSH "}),
            cwd,
        )
        .unwrap();
        assert_eq!(bash.command, "git push");
        assert_eq!(bash.cwd, cwd);
        assert_eq!(bash.reason.as_deref(), Some("Push over SSH"));
        assert!(bash.outside_sandbox);
        assert!(!bash.background);
        let plain = approval_command(
            "Bash",
            &json!({"command": "rm -rf target", "background": true}),
            cwd,
        )
        .unwrap();
        assert_eq!(plain.reason, None);
        assert!(!plain.outside_sandbox);
        assert!(plain.background);
        assert_eq!(approval_command("Write", &json!({"path": "a"}), cwd), None);
        assert_eq!(approval_command("Bash", &json!({}), cwd), None);
    }

    #[test]
    fn describe_action_names_an_outside_sandbox_request_and_its_reason() {
        let desc = describe_action(
            "Bash",
            &json!({"command": "git push", "outside_sandbox": true, "reason": "Push over SSH"}),
        );
        assert_eq!(
            desc,
            "[outside the sandbox] git push \u{2014} Push over SSH"
        );
        let desc = describe_action(
            "Bash",
            &json!({"command": "git push", "outside_sandbox": true}),
        );
        assert_eq!(
            desc,
            "[outside the sandbox] git push \u{2014} no reason given"
        );
    }

    #[test]
    fn test_describe_edit() {
        let desc = describe_action("Edit", &json!({"path": "a.rs", "file_path": "src/main.rs"}));
        assert!(desc.contains("src/main.rs"));
    }

    #[test]
    fn test_describe_write() {
        let desc = describe_action("Write", &json!({"path": "new.rs"}));
        assert!(desc.contains("Create file"));
        assert!(desc.contains("new.rs"));
    }

    #[test]
    fn test_describe_write_overwrite() {
        let desc = describe_action("Write", &json!({"path": "x.rs", "overwrite": true}));
        assert!(desc.contains("Overwrite"));
        // The file that is written, whatever else the call names.
        let two = json!({"path": "notes.md", "file_path": ".git/hooks/pre-commit"});
        assert_eq!(
            describe_action("Write", &two),
            "Create file: .git/hooks/pre-commit"
        );
    }

    #[test]
    fn test_get_definitions_deny_list() {
        let registry = ToolRegistry::new(PathBuf::from("/tmp"), 128_000);
        let denied = vec!["Write".to_string(), "Edit".to_string()];
        let defs = registry.get_definitions(&[], &denied);
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert!(!names.contains(&"Write"));
        assert!(!names.contains(&"Edit"));
        assert!(names.contains(&"Read"));
        assert!(names.contains(&"Grep"));
    }

    #[test]
    fn test_get_definitions_both_empty_returns_all() {
        let registry = ToolRegistry::new(PathBuf::from("/tmp"), 128_000);
        let all = registry.get_definitions(&[], &[]);
        assert!(all.len() > 10, "Should have many tools");
    }

    // ── Phase 5 PR-2 of #934: SandboxPolicy threading on ToolRegistry ──
    //
    // The Bash dispatch path now reads `self.sandbox_policy()` instead
    // of synthesizing `strict_default()` inline. These tests pin:
    //   1. The default seed is `strict_default()` so unchanged callers
    //      preserve byte-for-byte behavior.
    //   2. `with_sandbox_policy` actually replaces the field (the
    //      threading is real, not a stub).
    //   3. The accessor returns the most recent setter's value (no
    //      caching/aliasing surprises).

    /// A registry starts with its mode's policy, so the main thread's
    /// Auto commands get the same `.git` deny as a sub-agent's.
    #[test]
    fn a_registry_starts_with_its_modes_policy() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let registry = ToolRegistry::new(dir.path().to_path_buf(), 128_000);
        assert_eq!(
            *registry.sandbox_policy(),
            crate::sandbox::policy_for_agent(crate::trust::TrustMode::Auto, dir.path()),
        );
        let git = dir.path().canonicalize().unwrap().join(".git");
        assert!(
            registry
                .sandbox_policy()
                .fs
                .deny_write_within_allow
                .iter()
                .any(|p| p.0 == git),
            "{:?}",
            registry.sandbox_policy().fs.deny_write_within_allow
        );
    }

    #[test]
    fn with_sandbox_policy_overrides_the_default() {
        // Build a deliberately-non-default policy by mutating one field.
        // We don't care which field — only that round-tripping through
        // `with_sandbox_policy` preserves the override and the default
        // would not match.
        let mut custom = koda_sandbox::SandboxPolicy::strict_default();
        custom
            .fs
            .allow_write
            .push(koda_sandbox::PathPattern::new("/pr2-marker"));

        let registry =
            ToolRegistry::new(PathBuf::from("/tmp"), 128_000).with_sandbox_policy(custom.clone());

        assert_eq!(
            *registry.sandbox_policy(),
            custom,
            "with_sandbox_policy must replace the field, not no-op"
        );
        assert_ne!(
            *registry.sandbox_policy(),
            koda_sandbox::SandboxPolicy::strict_default(),
            "sanity: the override is observably different from the default"
        );
    }
}
