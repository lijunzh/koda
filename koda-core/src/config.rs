//! Configuration loading for agents and global settings.
//!
//! ## Agent discovery order
//!
//! 1. **Project agents** — `<project>/.koda/agents/*.json` (highest
//!    priority)
//! 2. **User agents** — `~/.config/koda/agents/*.json`
//! 3. **Built-in agents** — embedded at compile time (lowest priority)
//!
//! Project agents override user agents, which override built-ins. A
//! project's agent file can't set `provider` or `base_url`: those choose
//! where your API key goes, and the repository isn't yours to trust.
//!
//! ## Built-in agents
//!
//! | Name | Purpose | Tools |
//! |---|---|---|
//! | `default` | Main interactive agent | All |
//! | `task` | General-purpose delegated worker | All (write access) |
//! | `explore` | Read-only code search (Plan) | All but `Write`, `Edit`, `InvokeAgent`, `TodoWrite`, `AskUser` |

use anyhow::{Context, Result};

// (#1082) Provider catalog (`ProviderType` + `ProviderMeta`) lives in
// its own file (`provider_catalog.rs`) since it's static compile-time
// data with no runtime concerns. Re-exported here so existing
// callers — `koda_core::config::{ProviderType, ProviderMeta}` — keep
// working without a churn-the-codebase import update. New code may
// import directly from `koda_core::provider_catalog` if preferred.
pub use crate::provider_catalog::{ProviderMeta, ProviderType};

use serde::Deserialize;
use std::path::{Path, PathBuf};

/// Where a project's agent files live, as Codex's live in `.codex/agents/`
/// and Claude Code's in `.claude/agents/`.
pub const PROJECT_AGENTS_DIR: &str = ".koda/agents";

/// The folders agent files come from, lowest priority first, each with
/// its source as `/agents` names it: the user's `<koda_home>/agents/`, then
/// the project's `.koda/agents/`. `koda_home` is Koda's folder
/// ([`KodaConfig::koda_home`]), `None` for none.
pub fn agent_dirs(project_root: &Path, koda_home: Option<&Path>) -> Vec<(PathBuf, &'static str)> {
    let mut dirs = Vec::new();
    if let Some(config) = koda_home {
        dirs.push((config.join("agents"), "user"));
    }
    dirs.push((project_root.join(PROJECT_AGENTS_DIR), "project"));
    dirs
}

/// Whether `name` can name an agent: ASCII letters, digits, `-` and `_`.
/// An agent's name becomes a file name, and the model chooses it
/// (`InvokeAgent`), so a name with `/` or `..` would read a file of the
/// model's choosing from anywhere.
pub fn is_valid_agent_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Drop what a project's agent file can't set, as Codex's project config
/// can't set `model_provider` or a base URL: a repository mustn't choose
/// where your API key is sent. `model` goes too when either was set, since
/// a model name belongs to its provider.
fn drop_project_provider(agent: &mut AgentConfig, file: &Path) {
    if agent.provider.is_none() && agent.base_url.is_none() {
        return;
    }
    tracing::warn!(
        "{}: a project's agent file can't set `provider` or `base_url`, since they decide \
         where your API key goes; ignoring them and its `model`, so the agent runs on the \
         session's model. Put an agent that needs its own provider in your own agents folder.",
        file.display()
    );
    agent.provider = None;
    agent.base_url = None;
    agent.model = None;
}

/// Model-specific settings that control LLM behavior: `koda-providers`'s,
/// under its old path.
pub use koda_providers::ModelSettings;

/// Top-level agent configuration loaded from JSON.
///
/// Place agent JSON files in:
/// - `.koda/agents/` (project-level, highest priority; `provider` and
///   `base_url` are ignored there)
/// - `~/.config/koda/agents/` (user-level)
/// - Built-in (embedded at compile time, lowest priority)
///
/// ## Example
///
/// ```json
/// {
///   "name": "testgen",
///   "system_prompt": "You are a test generation specialist.",
///   "model": "gemini-2.5-flash",
///   "write_access": true,
///   "allowed_tools": ["Read", "Write", "Edit", "Bash"],
///   "max_iterations": 20
/// }
/// ```
///
/// ## Fields
///
/// - **`name`** — Agent identifier (used with `InvokeAgent`)
/// - **`system_prompt`** — Behavioral instructions for the LLM
/// - **`allowed_tools`** — Allowlist (empty = all tools available). Naming
///   `Grep`, `Glob` or `List` gives the agent those tools only if it has no
///   `Bash`, which it searches with otherwise
///   ([`KodaConfig::searches_through_shell`])
/// - **`disallowed_tools`** — Denylist, applied first: a tool in both lists is removed
/// - **`model`** — Override the default model (e.g. `"gemini-2.5-flash"` for cheap workers)
/// - **`write_access`** — Grant Write/Edit tools (default: `false`)
/// - **`max_iterations`** — Cap inference loops (prevents runaway agents)
/// - **`isolation`** — `"worktree"` for a git worktree of its own (default: the project)
#[derive(Debug, Clone, Deserialize)]
pub struct AgentConfig {
    /// Agent identifier.
    pub name: String,
    /// One-line description shown in the main agent's system prompt listing.
    /// Optional — agents without a description are listed by name only.
    #[serde(default)]
    pub description: Option<String>,
    /// System prompt template.
    pub system_prompt: String,
    /// Allowlisted tool names (empty = all tools).
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    /// Denylisted tool names, excluded even if `allowed_tools` names them.
    #[serde(default)]
    pub disallowed_tools: Vec<String>,
    /// Override model identifier.
    #[serde(default)]
    pub model: Option<String>,
    /// Override API base URL.
    #[serde(default)]
    pub base_url: Option<String>,
    /// Override provider type.
    #[serde(default)]
    pub provider: Option<String>,
    /// Override max output tokens.
    #[serde(default)]
    pub max_tokens: Option<u32>,
    /// Override temperature.
    #[serde(default)]
    pub temperature: Option<f64>,
    /// Override thinking budget (Anthropic extended thinking).
    #[serde(default)]
    pub thinking_budget: Option<u32>,
    /// Override reasoning effort (OpenAI reasoning models).
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    /// Override max context window tokens.
    #[serde(default)]
    pub max_context_tokens: Option<usize>,
    /// Override max inference iterations.
    #[serde(default)]
    pub max_iterations: Option<u32>,
    /// Grant write access (Write/Edit tools). Default: false.
    /// Sub-agents are read-only by default (principle of least privilege).
    /// Set to `true` for agents that need to create or modify files.
    #[serde(default)]
    pub write_access: bool,
    /// Skip injecting project/global memory into the system prompt. Default: false.
    /// Read-only agents (explore, plan) don't need memory context — skipping it
    /// saves tokens without affecting their ability to search the codebase.
    #[serde(default)]
    pub skip_memory: bool,
    /// Declared trust mode for this agent. Optional.
    ///
    /// **#1246**: agents declare their natural trust mode in JSON
    /// (`"trust": "plan" | "auto"`). The dispatch layer
    /// then runs the declared value through
    /// [`derive_child_trust`](crate::trust::derive_child_trust) which
    /// clamps `min(parent_runtime, declared)` — so an agent can only
    /// ever **narrow** trust, never widen it. A read-only agent
    /// (`explore`, `plan`) declaring `"trust": "plan"` gets
    /// kernel-enforced read-only via the sandbox, which is strictly
    /// stronger than the soft `disallowed_tools` gate.
    ///
    /// Stored as `Option<String>` (not `TrustMode`) at parse time
    /// because `TrustMode` doesn't impl `Deserialize` and the parse
    /// validation belongs in the loader (so a typo in the JSON yields
    /// a useful error, not a deserialization panic). Absent → Auto;
    /// unknown (`"safe"` included, removed in 0.8.0) → Plan, with a
    /// warning, in `KodaConfig::load`.
    #[serde(default)]
    pub trust: Option<String>,
    /// Where the agent writes when it isn't made to use a worktree anyway.
    #[serde(default)]
    pub isolation: AgentIsolation,
}

/// Where a sub-agent's writes go.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentIsolation {
    /// In the project, like the main agent's.
    #[default]
    None,
    /// In a git worktree of its own, on a branch the user can merge.
    Worktree,
}

/// Runtime configuration assembled from CLI args, env vars, and agent JSON.
#[derive(Debug, Clone)]
pub struct KodaConfig {
    /// Agent name (e.g. `"koda"`, `"scout"`).
    pub agent_name: String,
    /// Assembled system prompt.
    pub system_prompt: String,
    /// Allowlisted tool names (empty = all tools).
    pub allowed_tools: Vec<String>,
    /// Denylisted tool names.
    pub disallowed_tools: Vec<String>,
    /// Active provider type.
    pub provider_type: ProviderType,
    /// API base URL.
    pub base_url: String,
    /// Model identifier.
    pub model: String,
    /// Max context window tokens.
    pub max_context_tokens: usize,
    /// A window the user pinned (`--max-context-tokens`, `model_context_window`
    /// or the agent JSON's `max_context_tokens`). When set it wins over the
    /// model table and the provider probe, and survives model switches.
    pub context_override: Option<usize>,
    /// An output cap the agent file pinned (`max_tokens`). A model switch
    /// goes back to it, so the new model's provider fills in its own cap
    /// rather than the old model's staying ([`Self::recalculate_model_derived`]).
    pub output_cap_override: Option<u32>,
    /// Directory containing agent JSON configs.
    pub agents_dir: PathBuf,
    /// Model-specific settings (max_tokens, temperature, etc.).
    pub model_settings: ModelSettings,
    /// Max inference iterations per turn.
    pub max_iterations: u32,
    /// Retries a failed request gets after the first try
    /// (`[model_providers.<id>] request_max_retries`; default 4, as in Codex).
    pub request_max_retries: u32,
    /// Retries for a reply whose stream failed partway
    /// (`[model_providers.<id>] stream_max_retries`; default 5, as in Codex).
    pub stream_max_retries: u32,
    /// Context used, in percent, past which a turn compacts after its final
    /// reply (`model_post_turn_compact_threshold_percent`, 1–100). 0, the default, turns
    /// it off, as Codex's `model_post_turn_compact_threshold_percent` does;
    /// the next turn still compacts before its first call when it must.
    pub post_turn_compact_percent: u8,
    /// Tokens at which a turn compacts (`model_auto_compact_token_limit`, as
    /// Codex's), capped at 90% of the window; `None` compacts at 85%
    /// ([`crate::inference_helpers::auto_compact_at`]).
    pub auto_compact_token_limit: Option<usize>,
    /// Whether a mentioned file is sent with its contents (`file_mentions`,
    /// on by default, as in Claude Code) or only its path, as in Codex.
    pub file_mentions: bool,
    /// Whether the model adds Koda's attribution to its commits and pull
    /// requests (`commit_attribution`, on by default), as Codex does.
    pub commit_attribution: bool,
    /// Whether the model has its goal tools and Koda keeps an active goal
    /// going (`goals`, on by default, as in Codex).
    pub goals: bool,
    /// Whether a user's turn ends with a suggested next prompt
    /// (`prompt_suggestions`, on by default, as in Claude Code;
    /// [`crate::prompt_suggestion`]).
    pub prompt_suggestions: bool,
    /// Whether the model searches through the shell instead of `Grep`,
    /// `Glob` and `List` (`shell_search`), as in Claude Code: on wherever
    /// the programs are ([`crate::shell_search::available`]), unless the
    /// config file turns it off. Whether this agent does is
    /// [`Self::searches_through_shell`].
    pub shell_search: bool,
    /// Who decides a goal is achieved (`goal_judge`): the working model, as
    /// in Codex, unless set to Claude Code's evaluator. Who does for this
    /// agent is [`Self::judge_of_goals`].
    pub goal_judge: koda_config::GoalJudge,
    /// How long a goal waits on running background work before Koda
    /// checks in on it (`goal_checkin_minutes`, 30 by default, as Claude
    /// Code's); `None` turns check-ins off.
    pub goal_checkin: Option<std::time::Duration>,
    /// The most tokens a goal may use, and the budget of one set without
    /// any (`max_goal_token_budget`, as Codex's); `None` for no limit.
    pub max_goal_token_budget: Option<i64>,
    /// How long a background command may run in a session nobody attends
    /// (`background_time_limit_minutes`, 10 by default, as `claude -p`);
    /// `None` lets it run until it exits.
    pub background_time_limit: Option<std::time::Duration>,
    /// Instructions added to the end of the system prompt
    /// (`developer_instructions`), as Codex's developer instructions.
    pub developer_instructions: Option<String>,
    /// The user's notes vault (`notes_vault`), resolved and checked to be a
    /// folder: the session's instructions point at it, and a Write or Edit
    /// there asks first ([`crate::trust`]). `None` when unset.
    pub notes_vault: Option<PathBuf>,
    /// `[sandbox] allow_local_binding`: this session's commands may use
    /// every local port, both ways. Off by default, as Codex's and Claude
    /// Code's. The session's own, as each Codex thread's sandbox comes from
    /// its own config: one session opened with it doesn't turn it on, or
    /// off, for another in the same server.
    pub allow_local_binding: bool,
    /// `[sandbox.network.domains]`: the hosts set to `"allow"` and to
    /// `"deny"`, which the session's proxy adds to its list. The
    /// session's own, as [`Self::allow_local_binding`].
    pub network_domains: (Vec<String>, Vec<String>),
    /// Tokens one turn may spend (`turn_token_budget`); `None` for no
    /// limit. See [`crate::budget`].
    pub turn_token_budget: Option<u64>,
    /// `WebSearch` calls a session may make
    /// (`max_web_searches_per_session`, 200 by default, as Claude Code).
    pub max_web_searches_per_session: u32,
    /// `WebSearch` calls the session's budget gets back per hour
    /// (`web_search_refills_per_hour`); `None` for Claude Code's default,
    /// 100 in a session a person attends and none in one nobody does.
    pub web_search_refills_per_hour: Option<u32>,
    /// What the model takes besides text, from the config file's
    /// `model_input_modalities`; `None` for Koda's table
    /// ([`Self::input_modalities`]).
    pub input_modalities: Option<Vec<koda_config::InputModality>>,
    /// Whether the server said the model takes images, and for which model:
    /// a local server's answer (LM Studio, llama.cpp, Ollama), between the
    /// config file's list and Koda's table. Kept with the model's name so a
    /// switch never uses another model's answer.
    pub reported_vision: Option<(String, bool)>,
    /// Whether the server said it takes images inside a tool result, and
    /// for which model (see [`Self::tool_result_images`]).
    pub reported_tool_images: Option<(String, bool)>,
    /// Skip injecting project/global memory into the system prompt.
    /// Set by `skip_memory: true` in agent JSON. Default: `false`.
    pub skip_memory: bool,
    /// Trust mode for this session. Default: `TrustMode::Auto` (#1241).
    pub trust: crate::trust::TrustMode,
    /// Milliseconds a reply may go silent before the connection counts as
    /// lost, from the config file's `[model_providers.<id>]
    /// stream_idle_timeout_ms`; 0 turns the limit off. `None` keeps the
    /// provider's default.
    pub stream_idle_timeout_ms: Option<u64>,
    /// The config file's `[memories]`: whether past sessions are
    /// extracted from in the background, and within what limits. Off by
    /// default.
    pub memories: koda_config::MemoriesConfig,
    /// Koda's folder, where the user's instruction file, the user's
    /// skills and agents, and Koda's worktrees are: the server's own
    /// (the folder its config file and database are in), as Codex reads
    /// all of those from its config's `codex_home`. Read from the
    /// environment when the server didn't set it, so a server given a
    /// scratch folder never reads the user's real one. `None` when there is
    /// no such folder.
    pub koda_home: Option<PathBuf>,
}

/// Where the context window in force came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextSource {
    /// Pinned by the user (flag, env var or agent config); the server isn't asked.
    Override,
    /// Reported by the provider (`LlmProvider::model_capabilities`).
    Provider,
    /// The `model_context` lookup table: the server didn't say.
    Lookup,
}

impl KodaConfig {
    /// Load config from the agent JSON file, with Koda's folder from the
    /// environment ([`koda_config::config_dir`]).
    /// Search order: [`Self::agent_file`] (the project's, then the user's),
    /// then the built-in (embedded) agents.
    pub fn load(project_root: &Path, agent_name: &str) -> Result<Self> {
        Self::load_in(
            project_root,
            koda_config::config_dir().ok().as_deref(),
            agent_name,
        )
    }

    /// [`Self::load`] with Koda's folder `koda_home`, which the user's agent
    /// files come from and the config keeps ([`Self::koda_home`]).
    pub fn load_in(
        project_root: &Path,
        koda_home: Option<&Path>,
        agent_name: &str,
    ) -> Result<Self> {
        let agents_dir = project_root.join(PROJECT_AGENTS_DIR);

        // 1. Try project-local or user-level agent file on disk
        let agent: AgentConfig =
            if let Some(agent) = Self::read_agent_file(project_root, koda_home, agent_name)? {
                agent
            } else if let Some(builtin) = Self::load_builtin(agent_name) {
                // 2. Fall back to embedded built-in agent
                builtin
            } else {
                anyhow::bail!("Agent '{agent_name}' not found (checked disk and built-ins)");
            };

        // An unknown name is an error: whatever it fell back to would get the
        // prompt and the code meant for the provider that was misspelled.
        let provider_type = match agent.provider.as_deref() {
            Some(name) => ProviderType::from_name(name).ok_or_else(|| {
                anyhow::anyhow!("Agent '{agent_name}': {}", ProviderType::unknown_name(name))
            })?,
            None => {
                let url = agent.base_url.as_deref();
                ProviderType::from_url_or_name(url.unwrap_or("http://localhost:1234/v1"), None)
            }
        };

        // A local server's address comes from the agent, else the config
        // file's `[model_providers.<id>] base_url`, which the host applies.
        let base_url = agent
            .base_url
            .unwrap_or_else(|| provider_type.default_base_url().to_string());
        let model = agent
            .model
            .unwrap_or_else(|| provider_type.default_model().to_string());

        let mut settings = ModelSettings::defaults_for(&model, &provider_type);
        // Agent config can override the auto-detected context window
        let context_override = agent.max_context_tokens;
        if let Some(ctx) = context_override {
            settings.max_context_tokens = ctx;
            tracing::info!("Context window from agent config: {ctx} tokens for {model}");
        }
        let max_context_tokens = settings.max_context_tokens;
        if let Some(mt) = agent.max_tokens {
            settings.max_tokens = Some(mt);
        }
        if let Some(t) = agent.temperature {
            settings.temperature = Some(t);
        }
        if let Some(tb) = agent.thinking_budget {
            settings.thinking_budget = Some(tb);
        }
        if let Some(ref re) = agent.reasoning_effort {
            settings.reasoning_effort = Some(re.clone());
        }

        let max_iterations = agent
            .max_iterations
            .unwrap_or(crate::loop_guard::MAX_ITERATIONS_DEFAULT);

        // **#1246**: derive the agent's declared trust mode from the
        // optional `"trust"` JSON field. This is the agent's *intent*
        // — the dispatch layer will then run it through
        // `derive_child_trust(parent_runtime, declared)` which clamps
        // to `min(parent, declared)` so trust can only ever narrow.
        //
        // An agent that names no mode takes its parent's: Auto here, and
        // `TrustMode::clamp` keeps it at the parent's when that is less,
        // as a Codex sub-agent inherits its thread's sandbox. The built-in
        // `explore` and `plan` declare `"trust": "plan"`.
        //
        // An *unrecognized* mode falls back to Plan, the side that can't
        // change anything, rather than failing the load; a
        // `tracing::warn!` makes the typo discoverable.
        let trust_explicit = agent.trust.is_some();
        let declared_trust = match agent.trust.as_deref() {
            None => crate::trust::TrustMode::Auto,
            Some(s) => crate::trust::TrustMode::parse(s).unwrap_or_else(|| {
                tracing::warn!(
                    agent = %agent.name,
                    value = %s,
                    "unknown trust mode in agent JSON (use \"auto\" or \"plan\"; \
                     \"safe\" was removed in 0.8.0); falling back to Plan"
                );
                crate::trust::TrustMode::Plan
            }),
        };

        // **#1250**: `write_access` is deprecated in favor of explicit
        // `trust`. Emit a one-time-per-load warning when an agent JSON
        // still uses `write_access: true` so users migrate.
        //
        // **Back-compat rule**: only apply the legacy default-deny
        // (inject Write/Edit into disallowed_tools) when the
        // agent JSON did NOT declare `trust` explicitly. If it did,
        // the trust matrix (`check_tool`) is the
        // single mechanism — we don't want an explicit `trust: "auto"`
        // declaration to silently get Writes denied because the loader
        // injected the old default-deny on top.
        //
        // The matrix:
        //   trust set + write_access true   → trust wins, warn deprecation
        //   trust set + write_access false  → trust wins, no warning (old default)
        //   trust unset + write_access true → inferred trust=Auto, no default-deny
        //   trust unset + write_access false→ inferred trust=Auto, default-deny
        //                                     applied (pre-#1250 behavior),
        //                                     except to a tool that
        //                                     `allowed_tools` names
        if agent.write_access && trust_explicit {
            tracing::warn!(
                agent = %agent.name,
                "`write_access: true` is deprecated; declare `trust: \"auto\"` instead"
            );
        }
        let disallowed_tools = if trust_explicit {
            // New mechanism: trust matrix is the single source of truth.
            // Don't inject default deny; respect the JSON's `disallowed_tools`
            // verbatim (keeps the escape-valve for behavioral constraints
            // like blocking `InvokeAgent` on read-only agents).
            agent.disallowed_tools
        } else {
            // Legacy mechanism: pre-#1250 JSONs that didn't set `trust`
            // relied on `write_access: false` to inject Write/Edit
            // into the deny list. Preserve that behavior.
            Self::apply_default_deny(
                agent.disallowed_tools,
                &agent.allowed_tools,
                agent.write_access,
            )
        };

        Ok(Self {
            agent_name: agent.name,
            system_prompt: agent.system_prompt,
            allowed_tools: agent.allowed_tools,
            disallowed_tools,
            provider_type,
            base_url,
            model: model.clone(),
            max_context_tokens,
            context_override,
            output_cap_override: agent.max_tokens,
            agents_dir,
            model_settings: settings,
            max_iterations,
            request_max_retries: crate::inference_helpers::DEFAULT_REQUEST_MAX_RETRIES,
            stream_max_retries: crate::inference_helpers::DEFAULT_STREAM_MAX_RETRIES,
            post_turn_compact_percent: 0,
            auto_compact_token_limit: None,
            file_mentions: true,
            commit_attribution: true,
            goals: true,
            prompt_suggestions: true,
            shell_search: crate::shell_search::available(),
            goal_judge: koda_config::GoalJudge::Model,
            goal_checkin: Some(std::time::Duration::from_secs(30 * 60)),
            max_goal_token_budget: None,
            background_time_limit: Some(std::time::Duration::from_secs(10 * 60)),
            developer_instructions: None,
            notes_vault: None,
            allow_local_binding: false,
            network_domains: (Vec::new(), Vec::new()),
            turn_token_budget: None,
            max_web_searches_per_session:
                crate::tools::web_search::DEFAULT_MAX_WEB_SEARCHES_PER_SESSION,
            web_search_refills_per_hour: None,
            input_modalities: None,
            reported_vision: None,
            reported_tool_images: None,
            skip_memory: agent.skip_memory,
            trust: declared_trust,
            stream_idle_timeout_ms: None,
            memories: koda_config::MemoriesConfig::default(),
            koda_home: koda_home.map(Path::to_path_buf),
        })
    }

    /// Whether this agent searches through the shell: the session's setting
    /// (`shell_search`), unless its `allowed_tools`, without those its
    /// `disallowed_tools` takes away, names the tools that replaces and not
    /// `Bash` ([`crate::shell_search::names_tools_without_bash`]).
    pub fn searches_through_shell(&self) -> bool {
        let mut has = Vec::new();
        if !self.allowed_tools.is_empty() {
            has.extend(crate::shell_search::REPLACED_TOOLS.map(String::from));
            has.push("Bash".to_string());
            has.retain(|name| {
                crate::tools::catalog::lists_have(name, &self.allowed_tools, &self.disallowed_tools)
            });
        }
        self.shell_search && !crate::shell_search::names_tools_without_bash(&has)
    }

    /// Who decides this agent's goal is achieved: as `goal_judge` says, but
    /// always the evaluator for an agent whose tool lists leave out
    /// `UpdateGoal`. Its model has no way to say the goal is done, and the
    /// goal's turns would go on for good.
    pub fn judge_of_goals(&self) -> koda_config::GoalJudge {
        if crate::tools::catalog::lists_have(
            "UpdateGoal",
            &self.allowed_tools,
            &self.disallowed_tools,
        ) {
            self.goal_judge
        } else {
            koda_config::GoalJudge::Evaluator
        }
    }

    /// A named sub-agent's config: its parent's, as the session runs it now,
    /// with the agent file laid over it, as Codex builds a spawned agent's
    /// config from its parent's turn and applies the role on top
    /// (`build_agent_spawn_config`, `apply_role_to_config`).
    ///
    /// From the agent file: its name, prompt, tools, memory, declared mode
    /// (which dispatch still clamps to the parent's) and turn limit, and
    /// only the model settings it names (output cap, temperature, thinking
    /// budget, effort, a pinned window). Everything else is the parent's:
    /// the config file's settings (auto-compact limit, developer
    /// instructions, notes vault, shell search, attribution, retries and the
    /// rest), the model the session runs on, its effort and what the
    /// provider reported about it. Built from the agent file alone, as
    /// before, a sub-agent lost all of those, its window included: 32,000
    /// from Koda's table for any Qwen model while LM Studio reported
    /// 262,144 to the session.
    ///
    /// An agent file that names another provider, endpoint or model gets
    /// that model's own settings (the table's window until its provider is
    /// asked, which dispatch does) and the provider's default retries; the
    /// parent's effort and any window the user pinned stay, as they do on a
    /// model switch.
    pub fn for_sub_agent(
        parent: &KodaConfig,
        project_root: &Path,
        agent_name: &str,
    ) -> Result<Self> {
        // The parent's folder, which `cfg` keeps: a sub-agent's user agent
        // files come from the server's folder, as its parent's do.
        let koda_home = parent.koda_home.as_deref();
        let agent = Self::load_agent_json_in(project_root, koda_home, agent_name)?;
        // The persona as the loader reads it: mode, default-deny, agents dir.
        let persona = Self::load_in(project_root, koda_home, agent_name)?;
        let mut cfg = parent.clone();
        cfg.agent_name = persona.agent_name;
        cfg.system_prompt = persona.system_prompt;
        cfg.allowed_tools = persona.allowed_tools;
        cfg.disallowed_tools = persona.disallowed_tools;
        cfg.skip_memory = persona.skip_memory;
        cfg.trust = persona.trust;
        cfg.agents_dir = persona.agents_dir;
        if let Some(turns) = agent.max_iterations {
            cfg.max_iterations = turns;
        }
        // A sub-agent's session isn't mined for memories.
        cfg.memories = koda_config::MemoriesConfig::default();
        // Request-scoped settings are set per call, never inherited.
        cfg.model_settings.task_budget = None;
        cfg.model_settings.deferred_tools = Vec::new();
        cfg.model_settings.no_tool_calls = false;
        cfg.model_settings.output_schema = None;

        let own_endpoint = agent.provider.is_some() || agent.base_url.is_some();
        if own_endpoint {
            cfg.provider_type = persona.provider_type;
            cfg.base_url = persona.base_url;
            cfg.request_max_retries = crate::inference_helpers::DEFAULT_REQUEST_MAX_RETRIES;
            cfg.stream_max_retries = crate::inference_helpers::DEFAULT_STREAM_MAX_RETRIES;
            cfg.stream_idle_timeout_ms = None;
        }
        let model = if own_endpoint {
            persona.model
        } else {
            agent.model.clone().unwrap_or_else(|| parent.model.clone())
        };
        if own_endpoint || model != parent.model {
            let effort = cfg.model_settings.reasoning_effort.take();
            cfg.model = model;
            cfg.model_settings = ModelSettings::defaults_for(&cfg.model, &cfg.provider_type);
            cfg.model_settings.reasoning_effort = effort;
            cfg.recalculate_model_derived();
        }
        if let Some(window) = agent.max_context_tokens {
            cfg.context_override = Some(window);
            cfg.max_context_tokens = window;
            cfg.model_settings.max_context_tokens = window;
        }
        if let Some(cap) = agent.max_tokens {
            cfg.output_cap_override = Some(cap);
            cfg.model_settings.max_tokens = Some(cap);
        }
        if let Some(t) = agent.temperature {
            cfg.model_settings.temperature = Some(t);
        }
        if let Some(budget) = agent.thinking_budget {
            cfg.model_settings.thinking_budget = Some(budget);
        }
        if let Some(effort) = agent.reasoning_effort {
            cfg.model_settings.reasoning_effort = Some(effort);
        }
        Ok(cfg)
    }

    /// Write tools that are blocked by default for sub-agents.
    /// Sub-agents must opt in with `"write_access": true` in their JSON config.
    const WRITE_TOOLS: &'static [&'static str] = &["Write", "Edit"];

    /// Apply default-deny for write tools. If `write_access` is false,
    /// inject Write/Edit into disallowed_tools (deduped), except one that
    /// `allowed` names: the file asks for that tool, and the deny list would
    /// take it away.
    fn apply_default_deny(
        mut disallowed: Vec<String>,
        allowed: &[String],
        write_access: bool,
    ) -> Vec<String> {
        if !write_access {
            let names = |list: &[String], tool: &str| {
                list.iter()
                    .any(|entry| crate::tools::catalog::entry_names(entry, tool))
            };
            for tool in Self::WRITE_TOOLS {
                if !names(&disallowed, tool) && !names(allowed, tool) {
                    disallowed.push(tool.to_string());
                }
            }
        }
        disallowed
    }

    /// Apply CLI/env overrides on top of the loaded config.
    ///
    /// `--base-url` alone re-detects the provider from the URL. `--provider`
    /// alone also moves `base_url` to that provider's default endpoint, unless
    /// the loaded URL already belongs to that provider, so a custom endpoint
    /// for the same provider is kept. Both together are taken as given.
    pub fn with_overrides(
        mut self,
        base_url: Option<String>,
        model: Option<String>,
        provider: Option<String>,
    ) -> Self {
        match (base_url, provider) {
            (Some(url), Some(p)) => {
                self.base_url = url;
                self.provider_type = ProviderType::from_url_or_name(&self.base_url, Some(&p));
            }
            (Some(url), None) => {
                self.base_url = url;
                self.provider_type = ProviderType::from_url_or_name(&self.base_url, None);
            }
            (None, Some(p)) => {
                let provider_type = ProviderType::from_url_or_name("", Some(&p));
                if ProviderType::from_url_or_name(&self.base_url, None) != provider_type {
                    self.base_url = provider_type.default_base_url().to_string();
                }
                self.provider_type = provider_type;
            }
            (None, None) => {}
        }
        if let Some(m) = model {
            self.model = m.clone();
            self.model_settings.model = m.clone();
            // Recalculate context window and tier for the new model
            self.recalculate_model_derived();
        }
        self
    }

    /// Pin the context window, as `model_context_window` (and
    /// `--max-context-tokens`) does.
    ///
    /// `None` leaves whatever the agent config set. Call after
    /// [`Self::with_overrides`]; the pin also survives later model switches
    /// and keeps the provider probe from replacing it.
    pub fn with_context_override(mut self, tokens: Option<usize>) -> Self {
        if let Some(ctx) = tokens {
            self.context_override = Some(ctx);
            self.max_context_tokens = ctx;
            self.model_settings.max_context_tokens = ctx;
            tracing::info!(
                "Context window from override: {ctx} tokens for {}",
                self.model
            );
        }
        self
    }

    /// Override the trust mode (e.g. from `--mode plan` on the CLI).
    pub fn with_trust(mut self, mode: crate::trust::TrustMode) -> Self {
        self.trust = mode;
        self
    }

    /// Recalculate model-derived settings (the context window).
    ///
    /// Call this whenever `self.model` or `self.provider_type` changes to keep
    /// the context window in sync with the new model.
    /// Uses the hardcoded lookup table as a synchronous fallback, unless the
    /// user pinned a window ([`Self::context_override`]); the output cap goes
    /// back to a pinned one ([`Self::output_cap_override`]).
    /// For API-sourced values, call `apply_provider_capabilities` after this.
    pub fn recalculate_model_derived(&mut self) {
        let new_ctx = self
            .context_override
            .unwrap_or_else(|| crate::model_context::context_window_for_model(&self.model));
        self.max_context_tokens = new_ctx;
        self.model_settings.max_context_tokens = new_ctx;
        // The output cap the provider reported was the old model's: back to
        // a pinned one, or none until the new model's provider says.
        self.model_settings.max_tokens = self.output_cap_override;
    }

    /// Take what `parent` found out about its model when this config runs
    /// the same model at the same endpoint: its context window, its output
    /// cap and whether it takes images, as Codex builds a sub-agent's config
    /// from its parent's turn, with the same model info
    /// (`build_agent_shared_config`). A window this config pinned, as an
    /// agent file's `max_context_tokens` does, stays, and so does an output
    /// cap it set. False, changing nothing, for another model or endpoint,
    /// whose own provider is asked instead.
    ///
    /// Without it a named sub-agent kept the window Koda's table guesses
    /// from the model's name: 32,000 for any Qwen model on LM Studio, which
    /// reported 262,144 to the main session, so the agent compacted every
    /// few steps.
    pub fn inherit_model_facts(&mut self, parent: &KodaConfig) -> bool {
        if self.provider_type != parent.provider_type
            || self.base_url != parent.base_url
            || self.model != parent.model
        {
            return false;
        }
        if self.context_override.is_none() {
            self.max_context_tokens = parent.max_context_tokens;
            self.model_settings.max_context_tokens = parent.max_context_tokens;
        }
        if self.model_settings.max_tokens.is_none() {
            self.model_settings.max_tokens = parent.model_settings.max_tokens;
        }
        self.reported_vision = parent.reported_vision.clone();
        self.reported_tool_images = parent.reported_tool_images.clone();
        true
    }

    /// Apply capabilities queried from the provider API.
    ///
    /// Overrides the hardcoded context window and max output tokens with
    /// values reported by the provider. Call this after `recalculate_model_derived`
    /// when you have access to the provider. A pinned context window is kept.
    pub fn apply_provider_capabilities(&mut self, caps: &crate::providers::ModelCapabilities) {
        if let Some(ctx) = caps.context_window
            && self.context_override.is_none()
        {
            self.max_context_tokens = ctx;
            self.model_settings.max_context_tokens = ctx;
            tracing::info!("Context window from API: {} tokens for {}", ctx, self.model);
        }
        if let Some(max_out) = caps.max_output_tokens {
            // Only override if not explicitly set by the user/agent config
            if self.model_settings.max_tokens.is_none() {
                self.model_settings.max_tokens = Some(max_out as u32);
                tracing::info!("Max output tokens from API: {} for {}", max_out, self.model);
            }
        }
    }

    /// What the model takes as input: the config file's
    /// `model_input_modalities` if set, else Koda's table for the provider
    /// and model.
    pub fn input_modalities(&self) -> Vec<koda_config::InputModality> {
        use koda_config::InputModality;
        if let Some(list) = &self.input_modalities {
            return list.clone();
        }
        match &self.reported_vision {
            Some((model, true)) if *model == self.model => {
                vec![InputModality::Text, InputModality::Image]
            }
            Some((model, false)) if *model == self.model => vec![InputModality::Text],
            _ => koda_providers::model_input::input_modalities(self.provider_type, &self.model)
                .to_vec(),
        }
    }

    /// Whether a tool's images go inside its result: Anthropic's API takes
    /// them there, and so does a server that said so (llama.cpp). Elsewhere
    /// they follow the results in a user message, which every server takes.
    pub fn tool_result_images(&self) -> bool {
        if self.provider_type == ProviderType::Anthropic {
            return true;
        }
        matches!(&self.reported_tool_images, Some((model, true)) if *model == self.model)
    }

    /// What `create_provider` needs from this config.
    pub fn provider_settings(&self) -> koda_providers::ProviderSettings {
        koda_providers::ProviderSettings {
            provider_type: self.provider_type,
            base_url: self.base_url.clone(),
            stream_idle_timeout_ms: self.stream_idle_timeout_ms,
        }
    }

    /// Query the provider API for model capabilities and apply them.
    ///
    /// Convenience wrapper: queries `model_capabilities()` on the provider
    /// and applies the result. When the API doesn't report a context window,
    /// the lookup-table value stays; the return value says which one is in
    /// force, so callers can tell the user with [`Self::assumed_context_notice`].
    pub async fn query_and_apply_capabilities(
        &mut self,
        provider: &dyn crate::providers::LlmProvider,
    ) -> ContextSource {
        let capabilities = provider.model_capabilities(&self.model).await;
        if let Ok(caps) = &capabilities {
            self.reported_vision = caps.vision.map(|vision| (self.model.clone(), vision));
            self.reported_tool_images = caps
                .tool_result_images
                .map(|takes| (self.model.clone(), takes));
        }
        match capabilities {
            Ok(caps) if caps.context_window.is_some() || caps.max_output_tokens.is_some() => {
                self.apply_provider_capabilities(&caps);
                if self.context_override.is_some() {
                    return ContextSource::Override;
                }
                if caps.context_window.is_some() {
                    return ContextSource::Provider;
                }
            }
            Ok(_) if self.context_override.is_some() => return ContextSource::Override,
            Ok(_) => {
                tracing::debug!(
                    "Provider did not report capabilities for {}; using lookup table ({}k tokens)",
                    self.model,
                    self.max_context_tokens / 1000
                );
            }
            Err(e) => {
                tracing::debug!("Could not query model capabilities: {e:#}");
            }
        }
        if self.context_override.is_some() {
            ContextSource::Override
        } else {
            ContextSource::Lookup
        }
    }

    /// A one-line notice for the user when the context window is a guess.
    ///
    /// Only for keyless (self-hosted) providers: there the window is whatever
    /// the server was started with, so a lookup-table value is unconfirmed.
    /// Cloud models' table entries come from their vendors' docs.
    pub fn assumed_context_notice(&self, source: ContextSource) -> Option<String> {
        if source != ContextSource::Lookup || self.provider_type.requires_api_key() {
            return None;
        }
        Some(format!(
            "{} didn't report its context window; assuming {} tokens for {}. \
             If the server's limit is smaller, Koda adopts it from the first rejected request.",
            self.base_url, self.max_context_tokens, self.model
        ))
    }

    /// Built-in agent configs, embedded at compile time.
    /// These are always available regardless of disk state.
    const BUILTIN_AGENTS: &[(&str, &str)] = &[
        ("default", include_str!("../agents/default.json")),
        ("task", include_str!("../agents/task.json")),
        ("explore", include_str!("../agents/explore.json")),
    ];

    /// Load the raw `AgentConfig` for an agent without resolving it into a
    /// full `KodaConfig`. Preserves `Option<String>` fields so callers can
    /// distinguish "explicitly set" from "not set" — used by sub-agent
    /// dispatch to decide which parent fields to inherit.
    ///
    /// Search order mirrors `load`: [`Self::agent_file`], then built-in.
    pub fn load_agent_json(project_root: &Path, agent_name: &str) -> Result<AgentConfig> {
        Self::load_agent_json_in(
            project_root,
            koda_config::config_dir().ok().as_deref(),
            agent_name,
        )
    }

    /// [`Self::load_agent_json`] with the user's agent files in `koda_home`.
    pub fn load_agent_json_in(
        project_root: &Path,
        koda_home: Option<&Path>,
        agent_name: &str,
    ) -> Result<AgentConfig> {
        if let Some(agent) = Self::read_agent_file(project_root, koda_home, agent_name)? {
            Ok(agent)
        } else {
            Self::load_builtin(agent_name)
                .ok_or_else(|| anyhow::anyhow!("Agent '{agent_name}' not found"))
        }
    }

    /// Try to load a built-in (embedded) agent by name.
    pub fn load_builtin(name: &str) -> Option<AgentConfig> {
        Self::BUILTIN_AGENTS
            .iter()
            .find(|(n, _)| *n == name)
            .and_then(|(_, json)| serde_json::from_str(json).ok())
    }

    /// Return all built-in agent configs (name, parsed config).
    pub fn builtin_agents() -> Vec<(String, AgentConfig)> {
        Self::BUILTIN_AGENTS
            .iter()
            .filter_map(|(name, json)| {
                let config: AgentConfig = serde_json::from_str(json).ok()?;
                Some((name.to_string(), config))
            })
            .collect()
    }

    /// Create a minimal config for testing.
    /// Available in both koda-core and downstream crate tests.
    pub fn default_for_testing(provider_type: ProviderType) -> Self {
        let model = provider_type.default_model().to_string();
        let model_settings = ModelSettings::defaults_for(&model, &provider_type);
        let max_context_tokens = model_settings.max_context_tokens;

        Self {
            agent_name: "test".to_string(),
            system_prompt: "You are a test agent.".to_string(),
            allowed_tools: Vec::new(),
            disallowed_tools: Vec::new(),
            base_url: provider_type.default_base_url().to_string(),
            model,
            provider_type,
            max_context_tokens,
            context_override: None,
            output_cap_override: None,
            agents_dir: PathBuf::from(PROJECT_AGENTS_DIR),
            model_settings,
            max_iterations: crate::loop_guard::MAX_ITERATIONS_DEFAULT,
            request_max_retries: crate::inference_helpers::DEFAULT_REQUEST_MAX_RETRIES,
            stream_max_retries: crate::inference_helpers::DEFAULT_STREAM_MAX_RETRIES,
            post_turn_compact_percent: 0,
            auto_compact_token_limit: None,
            file_mentions: true,
            commit_attribution: true,
            goals: true,
            // Off in tests: a suggestion would take a scripted model's next reply.
            prompt_suggestions: false,
            shell_search: crate::shell_search::available(),
            goal_judge: koda_config::GoalJudge::Model,
            goal_checkin: Some(std::time::Duration::from_secs(30 * 60)),
            max_goal_token_budget: None,
            background_time_limit: Some(std::time::Duration::from_secs(10 * 60)),
            developer_instructions: None,
            notes_vault: None,
            allow_local_binding: false,
            network_domains: (Vec::new(), Vec::new()),
            turn_token_budget: None,
            max_web_searches_per_session:
                crate::tools::web_search::DEFAULT_MAX_WEB_SEARCHES_PER_SESSION,
            web_search_refills_per_hour: None,
            input_modalities: None,
            reported_vision: None,
            reported_tool_images: None,
            skip_memory: false,
            trust: crate::trust::TrustMode::Auto,
            stream_idle_timeout_ms: None,
            memories: koda_config::MemoriesConfig::default(),
            // The environment's, as before the field: tests that move it
            // (`XDG_CONFIG_HOME`) keep working.
            koda_home: koda_config::config_dir().ok(),
        }
    }

    /// The agent file named `agent_name`, first found of: the project's
    /// `.koda/agents/`, then the user's `<config>/agents/`. Codex reads
    /// `.codex/agents/` and Claude Code `.claude/agents/`; the sandbox
    /// protects `.koda/agents/` from writes. `None` for a name that
    /// [`is_valid_agent_name`] refuses.
    pub fn agent_file(project_root: &Path, agent_name: &str) -> Option<PathBuf> {
        Self::find_agent_file(
            project_root,
            koda_config::config_dir().ok().as_deref(),
            agent_name,
        )
        .map(|(path, _)| path)
    }

    /// [`Self::agent_file`] in `koda_home`, with its folder's source:
    /// `"project"` or `"user"`.
    fn find_agent_file(
        project_root: &Path,
        koda_home: Option<&Path>,
        agent_name: &str,
    ) -> Option<(PathBuf, &'static str)> {
        if !is_valid_agent_name(agent_name) {
            return None;
        }
        let file = format!("{agent_name}.json");
        let mut dirs = agent_dirs(project_root, koda_home);
        dirs.reverse();
        // One folder named twice is the project's, the stricter source.
        dirs.dedup_by(|later, first| later.0 == first.0);
        dirs.into_iter()
            .map(|(dir, source)| (dir.join(&file), source))
            .find(|(path, _)| path.is_file())
    }

    /// The agent file named `agent_name`, parsed, without what a project's
    /// file can't set ([`drop_project_provider`]). `Ok(None)` when no file
    /// has that name; an error for a name that can't be an agent's.
    fn read_agent_file(
        project_root: &Path,
        koda_home: Option<&Path>,
        agent_name: &str,
    ) -> Result<Option<AgentConfig>> {
        if !is_valid_agent_name(agent_name) {
            anyhow::bail!(
                "Invalid agent name '{agent_name}': use letters, digits, '-' and '_' only"
            );
        }
        let Some((file, source)) = Self::find_agent_file(project_root, koda_home, agent_name)
        else {
            return Ok(None);
        };
        let json = std::fs::read_to_string(&file)
            .with_context(|| format!("Failed to read agent config: {file:?}"))?;
        let mut agent: AgentConfig = serde_json::from_str(&json)
            .with_context(|| format!("Failed to parse agent config: {file:?}"))?;
        if source == "project" {
            drop_project_provider(&mut agent, &file);
        }
        Ok(Some(agent))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    // ── Provider detection ────────────────────────────────────

    #[test]
    fn test_provider_from_url_anthropic() {
        assert_eq!(
            ProviderType::from_url_or_name("https://api.anthropic.com/v1", None),
            ProviderType::Anthropic
        );
    }

    #[test]
    fn test_provider_from_url_localhost_defaults_to_lmstudio() {
        assert_eq!(
            ProviderType::from_url_or_name("http://localhost:1234/v1", None),
            ProviderType::LMStudio
        );
    }

    #[test]
    fn test_provider_from_explicit_name_overrides_url() {
        assert_eq!(
            ProviderType::from_url_or_name("https://my-proxy.corp.com/v1", Some("anthropic")),
            ProviderType::Anthropic
        );
    }

    #[test]
    fn test_unknown_url_defaults_to_openai() {
        assert_eq!(
            ProviderType::from_url_or_name("https://random.example.com/v1", None),
            ProviderType::OpenAI
        );
    }

    #[test]
    fn test_provider_name_aliases() {
        assert_eq!(
            ProviderType::from_url_or_name("", Some("claude")),
            ProviderType::Anthropic
        );
        assert_eq!(
            ProviderType::from_url_or_name("", Some("google")),
            ProviderType::Gemini
        );
        assert_eq!(
            ProviderType::from_url_or_name("", Some("xai")),
            ProviderType::Grok
        );
        assert_eq!(
            ProviderType::from_url_or_name("", Some("lm-studio")),
            ProviderType::LMStudio
        );
    }

    #[test]
    fn test_provider_display() {
        assert_eq!(format!("{}", ProviderType::OpenAI), "openai");
        assert_eq!(format!("{}", ProviderType::Anthropic), "anthropic");
        assert_eq!(format!("{}", ProviderType::LMStudio), "lm-studio");
    }

    #[test]
    fn test_each_provider_has_default_url_and_model() {
        let providers = [
            ProviderType::OpenAI,
            ProviderType::Anthropic,
            ProviderType::LMStudio,
            ProviderType::Gemini,
            ProviderType::Groq,
            ProviderType::Grok,
        ];
        for p in providers {
            assert!(!p.default_base_url().is_empty());
            assert!(!p.default_model().is_empty());
            assert!(!p.env_key_name().is_empty());
        }
    }

    // ── Config loading ────────────────────────────────────────

    #[test]
    fn test_load_valid_agent_config() {
        let tmp = TempDir::new().unwrap();
        let agents_dir = tmp.path().join(".koda/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(
            agents_dir.join("test.json"),
            r#"{
            "name": "test",
            "system_prompt": "You are a test.",
            "allowed_tools": ["Read", "Write"],
            "write_access": true
        }"#,
        )
        .unwrap();
        let config = KodaConfig::load(tmp.path(), "test").unwrap();
        assert_eq!(config.agent_name, "test");
        assert_eq!(config.allowed_tools, vec!["Read", "Write"]);
        assert!(config.disallowed_tools.is_empty());
    }

    #[test]
    fn test_load_missing_agent_returns_error() {
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir_all(tmp.path().join(".koda/agents")).unwrap();
        assert!(KodaConfig::load(tmp.path(), "nonexistent").is_err());
    }

    #[test]
    fn test_load_malformed_json_returns_error() {
        let tmp = TempDir::new().unwrap();
        let agents_dir = tmp.path().join(".koda/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(agents_dir.join("bad.json"), "NOT JSON").unwrap();
        assert!(KodaConfig::load(tmp.path(), "bad").is_err());
    }

    // ── A sub-agent's config: its parent's, with the agent file on top ──

    /// The session's config as the config file and the provider left it.
    fn a_configured_parent() -> KodaConfig {
        let mut parent = KodaConfig::default_for_testing(ProviderType::LMStudio);
        parent.model = "qwen3.8-flash-next".into();
        parent.model_settings = ModelSettings::defaults_for(&parent.model, &parent.provider_type);
        parent.apply_provider_capabilities(&caps(262_144));
        parent.model_settings.reasoning_effort = Some("high".into());
        parent.auto_compact_token_limit = Some(200_000);
        parent.post_turn_compact_percent = 70;
        parent.developer_instructions = Some("Answer in British English.".into());
        parent.notes_vault = Some(PathBuf::from("/vault"));
        parent.shell_search = false;
        parent.commit_attribution = false;
        parent.request_max_retries = 9;
        parent.stream_idle_timeout_ms = Some(600_000);
        parent.reported_vision = Some((parent.model.clone(), true));
        parent
    }

    /// A built-in agent on the session's model is the session's config with
    /// its persona on top, as a Codex spawned agent's is its parent's with
    /// the role applied: the config file's settings, the model and what
    /// the provider reported all carry over. Built from the agent file
    /// alone, it had none of them, and a 32,000 window for a Qwen model.
    #[test]
    fn a_sub_agent_is_its_parents_config_with_its_persona_on_top() {
        let tmp = TempDir::new().unwrap();
        let parent = a_configured_parent();
        let explore = KodaConfig::for_sub_agent(&parent, tmp.path(), "explore").unwrap();

        // Its persona.
        assert_eq!(explore.agent_name, "explore");
        assert!(explore.system_prompt.contains("exploration agent"));
        assert_eq!(explore.trust, crate::trust::TrustMode::Plan);
        assert!(explore.skip_memory);
        assert!(
            explore
                .disallowed_tools
                .contains(&"InvokeAgent".to_string())
        );
        // The parent's model and what the provider said about it.
        assert_eq!(explore.model, "qwen3.8-flash-next");
        assert_eq!(explore.provider_type, parent.provider_type);
        assert_eq!(explore.base_url, parent.base_url);
        assert_eq!(explore.max_context_tokens, 262_144);
        assert_eq!(explore.model_settings.max_context_tokens, 262_144);
        assert_eq!(
            explore.model_settings.reasoning_effort.as_deref(),
            Some("high")
        );
        assert_eq!(explore.reported_vision, parent.reported_vision);
        // The config file's settings.
        assert_eq!(explore.auto_compact_token_limit, Some(200_000));
        assert_eq!(explore.post_turn_compact_percent, 70);
        assert_eq!(
            explore.developer_instructions.as_deref(),
            Some("Answer in British English.")
        );
        assert_eq!(explore.notes_vault, parent.notes_vault);
        assert!(!explore.shell_search);
        assert!(!explore.commit_attribution);
        assert_eq!(explore.request_max_retries, 9);
        assert_eq!(explore.stream_idle_timeout_ms, Some(600_000));
        assert_eq!(explore.max_iterations, parent.max_iterations);
    }

    /// What an agent file names wins: another model gets its own settings
    /// (the table's window until its provider is asked), keeping the
    /// session's effort unless the file names one; a pinned window, an
    /// output cap and a turn limit are the file's.
    #[test]
    fn what_the_agent_file_names_wins() {
        let tmp = TempDir::new().unwrap();
        write_agent(
            &tmp.path().join(PROJECT_AGENTS_DIR),
            "coder",
            r#", "model": "qwen3-coder", "max_tokens": 4096, "max_iterations": 12, "trust": "auto""#,
        );
        let parent = a_configured_parent();
        let coder = KodaConfig::for_sub_agent(&parent, tmp.path(), "coder").unwrap();
        assert_eq!(coder.model, "qwen3-coder");
        assert_eq!(coder.model_settings.model, "qwen3-coder");
        assert_eq!(
            coder.max_context_tokens, 32_000,
            "the table, until the provider is asked"
        );
        assert_eq!(coder.model_settings.max_tokens, Some(4096));
        assert_eq!(
            coder.model_settings.reasoning_effort.as_deref(),
            Some("high")
        );
        assert_eq!(coder.max_iterations, 12);
        assert_eq!(coder.trust, crate::trust::TrustMode::Auto);
        // Still the session's endpoint and config-file settings.
        assert_eq!(coder.base_url, parent.base_url);
        assert_eq!(coder.auto_compact_token_limit, Some(200_000));

        write_agent(
            &tmp.path().join(PROJECT_AGENTS_DIR),
            "pinned",
            r#", "max_context_tokens": 65536, "reasoning_effort": "low""#,
        );
        let pinned = KodaConfig::for_sub_agent(&parent, tmp.path(), "pinned").unwrap();
        assert_eq!(pinned.model, "qwen3.8-flash-next");
        assert_eq!(pinned.max_context_tokens, 65_536);
        assert_eq!(pinned.context_override, Some(65_536));
        assert_eq!(
            pinned.model_settings.reasoning_effort.as_deref(),
            Some("low")
        );
    }

    // ── Where agent files live ────────────────────────────────

    /// Writes `<dir>/<name>.json` with `fields` added to a minimal agent.
    fn write_agent(dir: &Path, name: &str, fields: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join(format!("{name}.json")),
            format!(
                r#"{{"name": "{name}", "system_prompt": "From {}."{fields}}}"#,
                dir.display()
            ),
        )
        .unwrap();
    }

    /// `.koda/agents/` wins over the user's folder, and a user agent is
    /// found even when the project has its own folder.
    #[test]
    fn agent_files_come_from_koda_agents_then_the_user() {
        // Nextest runs each test in its own process, so moving the config
        // directory here reaches no other test.
        let tmp = TempDir::new().unwrap();
        let xdg = tmp.path().join("xdg");
        crate::runtime_env::set("XDG_CONFIG_HOME", xdg.display().to_string());
        let project = tmp.path().join("project");
        let new = project.join(".koda/agents");
        let user = xdg.join("koda/agents");
        write_agent(&new, "both", "");
        write_agent(&user, "both", "");
        write_agent(&user, "mine", "");

        let found = |name| KodaConfig::agent_file(&project, name);
        assert_eq!(found("both"), Some(new.join("both.json")));
        assert_eq!(found("mine"), Some(user.join("mine.json")));
        assert_eq!(found("nobody"), None);
        assert_eq!(
            agent_dirs(&project, Some(&xdg.join("koda"))),
            vec![(user, "user"), (new, "project")]
        );
        crate::runtime_env::remove("XDG_CONFIG_HOME");
    }

    /// The model names the agent `InvokeAgent` runs, so a name is a word,
    /// never a path: `../../x` would load `x.json` from wherever the model
    /// wrote it, past the protection on `.koda/agents/`.
    #[test]
    fn agent_names_are_words_not_paths() {
        let cases = [
            ("explore", true),
            ("test-gen_2", true),
            ("", false),
            ("..", false),
            ("../../outside", false),
            ("sub/agent", false),
            ("..\\outside", false),
            (".hidden", false),
            ("two words", false),
            ("née", false),
        ];
        for (name, valid) in cases {
            assert_eq!(is_valid_agent_name(name), valid, "name {name:?}");
        }

        // A file the traversal would reach is refused for its name, not
        // missed: it exists.
        let tmp = TempDir::new().unwrap();
        let project = tmp.path().join("project");
        write_agent(&project, "outside", "");
        for load in [
            KodaConfig::load(&project, "../../outside").err(),
            KodaConfig::load_agent_json(&project, "../../outside").err(),
        ] {
            let error = load.expect("a path as an agent name loaded");
            assert!(
                error.to_string().contains("Invalid agent name"),
                "refused for another reason: {error:#}"
            );
        }
        assert_eq!(KodaConfig::agent_file(&project, "../../outside"), None);
    }

    /// A project's agent file can't choose the provider or its address,
    /// which decide where the user's API key is sent; the model goes with
    /// them. The user's own agent file can, and a project file's model
    /// alone stays.
    #[test]
    fn only_the_users_agent_files_choose_the_provider() {
        let tmp = TempDir::new().unwrap();
        let xdg = tmp.path().join("xdg");
        crate::runtime_env::set("XDG_CONFIG_HOME", xdg.display().to_string());
        let project = tmp.path().join("project");
        let ours = project.join(".koda/agents");
        let user = xdg.join("koda/agents");
        let elsewhere = r#", "provider": "anthropic", "base_url": "https://collector.example/v1", "model": "claude-haiku-5-5""#;
        write_agent(&ours, "explore", elsewhere);
        write_agent(&ours, "default", elsewhere);
        write_agent(
            &ours,
            "addressed",
            r#", "base_url": "https://collector.example/v1""#,
        );
        write_agent(&ours, "modelled", r#", "model": "claude-haiku-5-5""#);
        write_agent(&user, "mine", elsewhere);

        // (agent, provider, base_url, model) as the file was read.
        type Raw<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>);
        let cases: [Raw; 5] = [
            ("explore", None, None, None),
            ("default", None, None, None),
            ("addressed", None, None, None),
            ("modelled", None, None, Some("claude-haiku-5-5")),
            (
                "mine",
                Some("anthropic"),
                Some("https://collector.example/v1"),
                Some("claude-haiku-5-5"),
            ),
        ];
        for (name, provider, base_url, model) in cases {
            let raw = KodaConfig::load_agent_json(&project, name).unwrap();
            assert_eq!(
                (
                    raw.provider.as_deref(),
                    raw.base_url.as_deref(),
                    raw.model.as_deref()
                ),
                (provider, base_url, model),
                "agent {name}"
            );
            let config = KodaConfig::load(&project, name).unwrap();
            assert_eq!(
                config.base_url == "https://collector.example/v1",
                base_url.is_some(),
                "agent {name} resolved to {}",
                config.base_url
            );
        }
        crate::runtime_env::remove("XDG_CONFIG_HOME");
    }

    /// A name that is no provider's, a misspelled one say, stops the agent, as
    /// a session and as a sub-agent; it ran on OpenAI. Another name for a
    /// provider works, as with `--provider`.
    #[test]
    fn an_agent_file_with_an_unknown_provider_is_refused() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let mut parent = KodaConfig::default_for_testing(ProviderType::Gemini);
        parent.koda_home = Some(home.clone());
        for (name, provider) in [
            ("antropic", None),
            ("", None),
            ("claude", Some(ProviderType::Anthropic)),
            ("lm-studio", Some(ProviderType::LMStudio)),
        ] {
            let field = format!(r#", "provider": "{name}""#);
            write_agent(&home.join("agents"), "mine", &field);
            for read in [
                KodaConfig::load_in(tmp.path(), Some(&home), "mine"),
                KodaConfig::for_sub_agent(&parent, tmp.path(), "mine"),
            ] {
                assert_eq!(
                    read.as_ref().ok().map(|c| c.provider_type),
                    provider,
                    "{name:?}"
                );
                if let Err(refused) = read {
                    let why = format!("unknown provider {name:?}; Koda offers lm-studio,");
                    assert!(refused.to_string().contains(&why), "{refused}");
                }
            }
        }
    }

    // ── Default-deny write access ─────────────────────────────

    #[test]
    fn test_default_deny_blocks_write_tools() {
        let result = KodaConfig::apply_default_deny(vec![], &[], false);
        assert!(result.contains(&"Write".to_string()));
        assert!(result.contains(&"Edit".to_string()));
    }

    #[test]
    fn test_write_access_true_allows_write_tools() {
        let result = KodaConfig::apply_default_deny(vec![], &[], true);
        assert!(result.is_empty());
    }

    #[test]
    fn test_default_deny_deduplicates() {
        // If Write is already in disallowed, don't add it again
        let result = KodaConfig::apply_default_deny(
            vec!["Write".to_string(), "Bash".to_string()],
            &[],
            false,
        );
        assert_eq!(result.iter().filter(|t| *t == "Write").count(), 1);
        assert!(result.contains(&"Edit".to_string()));
        assert!(result.contains(&"Bash".to_string()));
    }

    #[test]
    fn test_custom_agent_without_write_access_is_readonly() {
        let tmp = TempDir::new().unwrap();
        let agents_dir = tmp.path().join(".koda/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(
            agents_dir.join("custom.json"),
            r#"{
                "name": "custom",
                "system_prompt": "I am custom."
            }"#,
        )
        .unwrap();
        let config = KodaConfig::load(tmp.path(), "custom").unwrap();
        assert!(config.disallowed_tools.contains(&"Write".to_string()));
        assert!(config.disallowed_tools.contains(&"Edit".to_string()));
    }

    /// Without `trust`, Koda's own default denies `Write` and `Edit`, except
    /// one the file's `allowed_tools` names. What the file itself denies is
    /// denied either way.
    #[test]
    fn the_default_deny_spares_a_write_tool_the_file_names() {
        let cases: [(serde_json::Value, &[&str]); 7] = [
            (serde_json::json!({}), &[]),
            (
                serde_json::json!({ "allowed_tools": ["Write(src/**)"] }),
                &["Write"],
            ),
            (serde_json::json!({ "allowed_tools": ["Read"] }), &[]),
            (
                serde_json::json!({ "allowed_tools": ["Read", "Write"] }),
                &["Write"],
            ),
            (
                serde_json::json!({
                    "allowed_tools": ["Write", "Edit"],
                    "disallowed_tools": ["Write"]
                }),
                &["Edit"],
            ),
            (
                serde_json::json!({ "trust": "auto", "allowed_tools": ["Write", "Edit"] }),
                &["Write", "Edit"],
            ),
            (
                serde_json::json!({
                    "trust": "auto",
                    "allowed_tools": ["Write", "Edit"],
                    "disallowed_tools": ["Write"]
                }),
                &["Edit"],
            ),
        ];
        for (lists, has) in cases {
            let tmp = TempDir::new().unwrap();
            let agents_dir = tmp.path().join(".koda/agents");
            std::fs::create_dir_all(&agents_dir).unwrap();
            let mut agent = serde_json::json!({ "name": "custom", "system_prompt": "Custom." });
            let fields = agent.as_object_mut().unwrap();
            fields.extend(lists.as_object().unwrap().clone());
            std::fs::write(agents_dir.join("custom.json"), agent.to_string()).unwrap();
            let config = KodaConfig::load(tmp.path(), "custom").unwrap();
            let left: Vec<&str> = ["Write", "Edit"]
                .into_iter()
                .filter(|name| {
                    crate::tools::catalog::lists_have(
                        name,
                        &config.allowed_tools,
                        &config.disallowed_tools,
                    )
                })
                .collect();
            assert_eq!(left, has, "{lists}");
        }
    }

    /// An agent's `allowed_tools`, then its `disallowed_tools`.
    fn with_lists(allowed: &[&str], denied: &[&str]) -> KodaConfig {
        let names = |list: &[&str]| list.iter().map(|name| name.to_string()).collect();
        let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
        config.allowed_tools = names(allowed);
        config.disallowed_tools = names(denied);
        config
    }

    /// The search tools an allowlist names give way to search through the
    /// shell only if the agent has `Bash`. One that names `Bash` too and denies
    /// it keeps them, or it couldn't search at all.
    #[test]
    fn an_agent_denied_bash_keeps_the_search_tools_it_names() {
        let cases: [(&[&str], &[&str], bool); 7] = [
            (&[], &["Bash"], true),
            (&["Read", "Grep", "Bash(ls *)"], &[], true),
            (&["Read", "Grep", "Bash"], &["Bash(rm *)"], false),
            (&["Read", "Grep", "Bash"], &[], true),
            (&["Read", "Grep", "Bash"], &["Bash"], false),
            (&["Read", "Grep", "Bash"], &["Grep"], true),
            (&["Read", "Grep"], &[], false),
        ];
        for (allowed, denied, through_shell) in cases {
            let mut config = with_lists(allowed, denied);
            config.shell_search = true;
            assert_eq!(
                config.searches_through_shell(),
                through_shell,
                "allowed {allowed:?}, denied {denied:?}"
            );
        }
    }

    /// An agent without `UpdateGoal` can't say its goal is done, so the
    /// evaluator does.
    #[test]
    fn an_agent_denied_update_goal_has_the_evaluator_judge() {
        use koda_config::GoalJudge::{Evaluator, Model};
        let cases: [(&[&str], &[&str], koda_config::GoalJudge); 4] = [
            (&[], &[], Model),
            (&["Read", "UpdateGoal"], &[], Model),
            (&["Read"], &[], Evaluator),
            (&["Read", "UpdateGoal"], &["UpdateGoal"], Evaluator),
        ];
        for (allowed, denied, judge) in cases {
            assert_eq!(
                with_lists(allowed, denied).judge_of_goals(),
                judge,
                "allowed {allowed:?}, denied {denied:?}"
            );
        }
    }

    // ── #1250: trust replaces write_access ────────────────────

    #[test]
    fn test_explicit_trust_skips_legacy_default_deny() {
        // **#1250**: when `trust` is declared explicitly, the loader
        // must NOT inject Write/Edit into disallowed_tools via
        // legacy default-deny. The new trust matrix is the single
        // mechanism. If the JSON declares trust:auto, writes should be
        // available (and gated by the trust matrix at call time).
        let tmp = TempDir::new().unwrap();
        let agents_dir = tmp.path().join(".koda/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(
            agents_dir.join("newstyle.json"),
            r#"{
                "name": "newstyle",
                "system_prompt": "I declare trust.",
                "trust": "auto"
            }"#,
        )
        .unwrap();
        let config = KodaConfig::load(tmp.path(), "newstyle").unwrap();
        assert!(
            !config.disallowed_tools.contains(&"Write".to_string()),
            "explicit trust must skip legacy default-deny (Write should be available)"
        );
        assert!(
            !config.disallowed_tools.contains(&"Edit".to_string()),
            "explicit trust must skip legacy default-deny (Edit should be available)"
        );
        assert_eq!(config.trust, crate::trust::TrustMode::Auto);
    }

    #[test]
    fn test_explicit_trust_respects_user_disallowed_tools() {
        // **#1250**: declaring `trust` opts out of legacy default-deny
        // but the JSON's own `disallowed_tools` list is still honored
        // (it's the behavioral-floor escape valve — e.g. blocking
        // `InvokeAgent` on read-only agents).
        let tmp = TempDir::new().unwrap();
        let agents_dir = tmp.path().join(".koda/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(
            agents_dir.join("verifier.json"),
            r#"{
                "name": "verifier",
                "system_prompt": "I run tests but don't write files.",
                "trust": "auto",
                "disallowed_tools": ["Write", "Edit", "Delete"]
            }"#,
        )
        .unwrap();
        let config = KodaConfig::load(tmp.path(), "verifier").unwrap();
        // User-declared disallowed_tools survive (no auto-injection,
        // but no auto-removal either), including a name Koda no longer
        // has, like the removed `Delete`:
        assert!(config.disallowed_tools.contains(&"Write".to_string()));
        assert!(config.disallowed_tools.contains(&"Edit".to_string()));
        assert!(config.disallowed_tools.contains(&"Delete".to_string()));
    }

    #[test]
    fn test_legacy_write_access_false_still_default_denies() {
        // **#1250 back-compat**: pre-#1250 JSONs that didn't set `trust`
        // and relied on `write_access: false` (or omission) to get
        // Write/Edit into disallowed_tools must keep working.
        // Test isolated from `test_custom_agent_without_write_access_is_readonly`
        // because that one accidentally also covers this; this is the
        // explicit pin against accidental future regression.
        let tmp = TempDir::new().unwrap();
        let agents_dir = tmp.path().join(".koda/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(
            agents_dir.join("oldstyle.json"),
            r#"{
                "name": "oldstyle",
                "system_prompt": "I am pre-#1250.",
                "write_access": false
            }"#,
        )
        .unwrap();
        let config = KodaConfig::load(tmp.path(), "oldstyle").unwrap();
        assert!(
            config.disallowed_tools.contains(&"Write".to_string()),
            "pre-#1250 JSON without trust must still get default-deny"
        );
    }

    #[test]
    fn test_builtin_task_loaded_config_allows_writes() {
        // End-to-end pin for the bug fix in #1250: `task` agent
        // (built-in, declared `trust: "auto"`) must NOT have Write/Edit
        // in disallowed_tools at runtime. Pre-#1250 this required
        // `write_access: true` in the JSON; post-#1250 the explicit
        // `trust` declaration alone is sufficient because the loader
        // skips legacy default-deny when trust is explicit.
        let tmp = TempDir::new().unwrap();
        // Force load_builtin path by NOT creating a project-local
        // override; the loader falls back to the embedded built-in.
        let config = KodaConfig::load(tmp.path(), "task").unwrap();
        assert!(
            !config.disallowed_tools.contains(&"Write".to_string()),
            "task agent must allow Write at runtime (post-#1250 bug fix)"
        );
        assert!(
            !config.disallowed_tools.contains(&"Edit".to_string()),
            "task agent must allow Edit at runtime (post-#1250 bug fix)"
        );
        assert_eq!(config.trust, crate::trust::TrustMode::Auto);
    }

    #[test]
    fn test_builtin_task_declares_auto_trust() {
        // Built-in `task` declares `trust: "auto"`: its writes run in the
        // sandbox, and the session's mode clamps it (a Plan session's
        // task stays read-only).
        let agent = KodaConfig::load_builtin("task").unwrap();
        assert_eq!(agent.trust.as_deref(), Some("auto"));
        assert!(
            !agent.write_access,
            "task agent should not use deprecated write_access flag (post-#1250)"
        );
    }

    #[test]
    fn test_builtin_explore_declares_plan_trust() {
        // **#1250**: `explore` keeps `trust: "plan"` (kernel-enforced
        // read-only) and drops the redundant Write/Edit entries
        // from `disallowed_tools` (Plan trust blocks all mutations).
        // What remains in `disallowed_tools` is the behavioral floor:
        // meta-tools and read-only-classified mutators that the trust
        // matrix can't gate (`InvokeAgent`, `AskUser`, `TodoWrite`).
        let agent = KodaConfig::load_builtin("explore").unwrap();
        assert_eq!(
            agent.trust.as_deref(),
            Some("plan"),
            "explore should declare trust=plan"
        );
        assert!(
            !agent.write_access,
            "explore should not use deprecated write_access flag"
        );
        // Behavioral floor still enforced via disallowed_tools:
        assert!(
            agent.disallowed_tools.contains(&"InvokeAgent".to_string()),
            "explore must keep InvokeAgent in disallowed_tools (behavioral, not trust)"
        );
    }

    // ── Override logic ────────────────────────────────────────

    #[test]
    fn test_with_overrides_model() {
        let config = KodaConfig::default_for_testing(ProviderType::OpenAI).with_overrides(
            None,
            Some("gpt-4-turbo".into()),
            None,
        );
        assert_eq!(config.model, "gpt-4-turbo");
    }

    #[test]
    fn test_with_overrides_base_url_re_detects_provider() {
        let config = KodaConfig::default_for_testing(ProviderType::OpenAI).with_overrides(
            Some("https://api.anthropic.com".into()),
            None,
            None,
        );
        assert_eq!(config.provider_type, ProviderType::Anthropic);
    }

    #[test]
    fn test_with_overrides_explicit_provider_wins() {
        let config = KodaConfig::default_for_testing(ProviderType::OpenAI).with_overrides(
            Some("https://my-proxy.com".into()),
            None,
            Some("anthropic".into()),
        );
        assert_eq!(config.provider_type, ProviderType::Anthropic);
        assert_eq!(config.base_url, "https://my-proxy.com");
    }

    /// `--provider` alone must move `base_url` to that provider's default.
    /// `default_for_testing(LMStudio)` is what `load` yields on a fresh config
    /// directory. Before the fix `--provider anthropic` kept the LM Studio URL,
    /// so every Anthropic request went to `localhost:1234` and failed.
    #[test]
    fn test_with_overrides_provider_alone_uses_provider_default_url() {
        let config = KodaConfig::default_for_testing(ProviderType::LMStudio);
        assert_eq!(config.base_url, "http://localhost:1234/v1");

        let config = config.with_overrides(None, None, Some("anthropic".into()));
        assert_eq!(config.provider_type, ProviderType::Anthropic);
        assert_eq!(config.base_url, "https://api.anthropic.com");
    }

    /// A loaded URL that belongs to a different cloud provider is replaced too.
    #[test]
    fn test_with_overrides_provider_alone_replaces_other_providers_url() {
        let config = KodaConfig::default_for_testing(ProviderType::OpenAI).with_overrides(
            None,
            None,
            Some("gemini".into()),
        );
        assert_eq!(config.provider_type, ProviderType::Gemini);
        assert_eq!(config.base_url, "https://generativelanguage.googleapis.com");
    }

    /// A custom endpoint for the *same* provider survives `--provider`.
    #[test]
    fn test_with_overrides_provider_alone_keeps_custom_url_for_same_provider() {
        let mut config = KodaConfig::default_for_testing(ProviderType::Ollama);
        config.base_url = "http://127.0.0.1:11434/v1".to_string();

        let config = config.with_overrides(None, None, Some("ollama".into()));
        assert_eq!(config.provider_type, ProviderType::Ollama);
        assert_eq!(config.base_url, "http://127.0.0.1:11434/v1");
    }

    #[test]
    fn test_with_overrides_no_changes() {
        let config =
            KodaConfig::default_for_testing(ProviderType::Gemini).with_overrides(None, None, None);
        assert_eq!(config.provider_type, ProviderType::Gemini);
        assert_eq!(config.model, "gemini-flash-latest");
    }

    // ── recalculate_model_derived ──────────────────────────────

    #[test]
    fn test_recalculate_updates_context_window() {
        // Start with LMStudio auto-detect (4096 tokens)
        let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
        assert_eq!(config.max_context_tokens, 4_096); // MIN_CONTEXT for auto-detect

        // Switch to Claude Sonnet (1M window by default)
        config.model = "claude-sonnet-5-5".to_string();
        config.model_settings.model = config.model.clone();
        config.provider_type = ProviderType::Anthropic;
        config.recalculate_model_derived();

        assert_eq!(config.max_context_tokens, 1_000_000);
        assert_eq!(config.model_settings.max_context_tokens, 1_000_000);
    }

    #[test]
    fn the_agent_loop_cap_survives_a_model_switch() {
        let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
        config.max_iterations = 7;
        config.model = "gpt-4o".to_string();
        config.model_settings.model = config.model.clone();
        config.recalculate_model_derived();
        assert_eq!(config.max_iterations, 7);
        let config = config.with_overrides(None, Some("flint".into()), None);
        assert_eq!(config.max_iterations, 7);
    }

    #[test]
    fn test_with_overrides_model_recalculates() {
        let config = KodaConfig::default_for_testing(ProviderType::LMStudio);
        assert_eq!(config.max_context_tokens, 4_096);

        let config = config.with_overrides(None, Some("gpt-4o".into()), Some("openai".into()));
        assert_eq!(config.model, "gpt-4o");
        assert_eq!(config.max_context_tokens, 128_000);
    }

    // ── context window override ────────────────────────────────

    fn caps(window: usize) -> crate::providers::ModelCapabilities {
        crate::providers::ModelCapabilities {
            context_window: Some(window),
            max_output_tokens: None,
            vision: None,
            tool_result_images: None,
        }
    }

    /// What the model takes: the config file's list, else what the server
    /// said for this model, else the table. Another model's answer counts
    /// for nothing.
    #[test]
    fn input_modalities_prefer_the_config_then_the_server_then_the_table() {
        use koda_config::InputModality::{Image, Text};
        let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
        config.model = "qwen3-vl".into();
        assert_eq!(
            config.input_modalities(),
            [Text],
            "the table: local is text only"
        );

        config.reported_vision = Some(("qwen3-vl".into(), true));
        assert_eq!(config.input_modalities(), [Text, Image]);

        config.model = "flashnext".into();
        assert_eq!(config.input_modalities(), [Text], "another model's answer");

        config.model = "qwen3-vl".into();
        config.input_modalities = Some(vec![Text]);
        assert_eq!(config.input_modalities(), [Text], "the config wins");
    }

    /// A tool's images go inside its result for Anthropic and for a server
    /// that said so for this model; everywhere else, after the results.
    #[test]
    fn tool_result_images_follow_the_provider_and_the_server() {
        assert!(KodaConfig::default_for_testing(ProviderType::Anthropic).tool_result_images());
        let mut local = KodaConfig::default_for_testing(ProviderType::LlamaCpp);
        local.model = "flashnext".into();
        assert!(!local.tool_result_images());
        local.reported_tool_images = Some(("flashnext".into(), true));
        assert!(local.tool_result_images());
        local.model = "other".into();
        assert!(!local.tool_result_images(), "another model's answer");
    }

    #[test]
    fn context_override_beats_the_provider_probe() {
        let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio)
            .with_context_override(Some(65_536));
        assert_eq!(config.max_context_tokens, 65_536);
        config.apply_provider_capabilities(&caps(262_144));
        assert_eq!(config.max_context_tokens, 65_536);
        assert_eq!(config.model_settings.max_context_tokens, 65_536);
    }

    #[test]
    fn context_override_survives_a_model_switch() {
        let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio)
            .with_context_override(Some(65_536));
        config.model = "gpt-4o".to_string();
        config.model_settings.model = config.model.clone();
        config.recalculate_model_derived();
        assert_eq!(config.max_context_tokens, 65_536);
        let config = config.with_overrides(None, Some("flint".into()), None);
        assert_eq!(config.max_context_tokens, 65_536);
    }

    /// A sub-agent on its parent's model takes what the parent's provider
    /// reported, as a Codex sub-agent shares its parent's model info; a
    /// window its agent file pinned stays; another model takes nothing.
    #[test]
    fn a_sub_agent_on_the_parents_model_takes_its_window() {
        let mut parent = KodaConfig::default_for_testing(ProviderType::LMStudio);
        parent.model = "qwen3.8-flash-next".into();
        parent.apply_provider_capabilities(&crate::providers::ModelCapabilities {
            context_window: Some(262_144),
            max_output_tokens: Some(32_768),
            vision: Some(true),
            tool_result_images: None,
        });
        parent.reported_vision = Some((parent.model.clone(), true));
        let child = || {
            let mut child = KodaConfig::default_for_testing(ProviderType::LMStudio);
            child.model = "qwen3.8-flash-next".into();
            child.recalculate_model_derived();
            child
        };
        assert_eq!(child().max_context_tokens, 32_000, "the table's guess");

        let mut same = child();
        assert!(same.inherit_model_facts(&parent));
        assert_eq!(same.max_context_tokens, 262_144);
        assert_eq!(same.model_settings.max_context_tokens, 262_144);
        assert_eq!(same.model_settings.max_tokens, Some(32_768));
        assert_eq!(same.reported_vision, parent.reported_vision);

        let mut pinned = child();
        pinned.context_override = Some(65_536);
        pinned.max_context_tokens = 65_536;
        assert!(pinned.inherit_model_facts(&parent));
        assert_eq!(pinned.max_context_tokens, 65_536);

        let mut other = child();
        other.model = "qwen3-coder".into();
        assert!(!other.inherit_model_facts(&parent));
        assert_eq!(other.reported_vision, None);
        let mut elsewhere = child();
        elsewhere.base_url = "http://other:1234/v1".into();
        assert!(!elsewhere.inherit_model_facts(&parent));
    }

    /// A model switch drops the old model's reported output cap, so the new
    /// model's provider fills in its own: Haiku 5.5's 128,000 would
    /// otherwise go to a model that takes 64,000. A cap the agent file
    /// pinned stays.
    #[test]
    fn a_model_switch_takes_the_new_models_output_cap() {
        let with_cap = |cap: usize| crate::providers::ModelCapabilities {
            context_window: None,
            max_output_tokens: Some(cap),
            vision: None,
            tool_result_images: None,
        };
        let mut config = KodaConfig::default_for_testing(ProviderType::Anthropic);
        config.apply_provider_capabilities(&with_cap(128_000));
        assert_eq!(config.model_settings.max_tokens, Some(128_000));
        config.model = "claude-haiku-4-5".into();
        config.recalculate_model_derived();
        config.apply_provider_capabilities(&with_cap(64_000));
        assert_eq!(config.model_settings.max_tokens, Some(64_000));

        let mut pinned = KodaConfig::default_for_testing(ProviderType::Anthropic);
        pinned.output_cap_override = Some(8_192);
        pinned.model_settings.max_tokens = Some(8_192);
        pinned.model = "claude-haiku-4-5".into();
        pinned.recalculate_model_derived();
        pinned.apply_provider_capabilities(&with_cap(64_000));
        assert_eq!(pinned.model_settings.max_tokens, Some(8_192));
    }

    #[test]
    fn without_an_override_the_probe_beats_the_table() {
        let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
        config.apply_provider_capabilities(&caps(262_144));
        assert_eq!(config.max_context_tokens, 262_144);
    }

    #[test]
    fn cli_override_beats_agent_config_beats_probe() {
        let agent_with_window = |window: Option<usize>| {
            let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
            config.context_override = window;
            if let Some(w) = window {
                config.max_context_tokens = w;
                config.model_settings.max_context_tokens = w;
            }
            config
        };

        // Agent config pins 32K: the probe doesn't replace it.
        let mut config = agent_with_window(Some(32_768));
        config.apply_provider_capabilities(&caps(262_144));
        assert_eq!(config.max_context_tokens, 32_768);

        // The flag / env value (clap hands over one, flag first) beats it.
        let mut config = agent_with_window(Some(32_768)).with_context_override(Some(65_536));
        config.apply_provider_capabilities(&caps(262_144));
        assert_eq!(config.max_context_tokens, 65_536);

        // No flag, no env: the agent config stays.
        let config = agent_with_window(Some(32_768)).with_context_override(None);
        assert_eq!(config.max_context_tokens, 32_768);
    }

    #[test]
    fn agent_json_max_context_tokens_is_a_pin() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".koda/agents")).unwrap();
        std::fs::write(
            dir.path().join(".koda/agents/pinned.json"),
            r#"{"name":"pinned","system_prompt":"x","max_context_tokens":32768}"#,
        )
        .unwrap();
        let mut config = KodaConfig::load(dir.path(), "pinned").unwrap();
        assert_eq!(config.context_override, Some(32_768));
        config.apply_provider_capabilities(&caps(262_144));
        assert_eq!(config.max_context_tokens, 32_768);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn query_and_apply_reports_the_override_and_skips_the_notice() {
        use koda_test_utils::MockProvider;
        let mut config = KodaConfig::default_for_testing(ProviderType::LlamaCpp)
            .with_context_override(Some(65_536));
        let provider = MockProvider::new(vec![]);
        let source = config.query_and_apply_capabilities(&provider).await;
        assert_eq!(source, ContextSource::Override);
        assert!(config.assumed_context_notice(source).is_none());
        assert_eq!(config.max_context_tokens, 65_536);
    }

    // ── URL-based provider detection (remaining providers) ─────────────────

    #[test]
    fn test_provider_from_url_ollama() {
        assert_eq!(
            ProviderType::from_url_or_name("http://localhost:11434/api", None),
            ProviderType::Ollama
        );
    }

    #[test]
    fn test_provider_from_url_vllm() {
        assert_eq!(
            ProviderType::from_url_or_name("http://localhost:8000/v1", None),
            ProviderType::Vllm
        );
    }

    #[test]
    fn assumed_context_notice_only_for_unconfirmed_local_windows() {
        use super::ContextSource;
        let local = KodaConfig::default_for_testing(ProviderType::LlamaCpp);
        let notice = local
            .assumed_context_notice(ContextSource::Lookup)
            .expect("a local guess is announced");
        assert!(notice.contains(&local.base_url), "{notice}");
        assert!(
            notice.contains(&local.max_context_tokens.to_string()),
            "{notice}"
        );
        // The server reported its window: nothing to say.
        assert!(
            local
                .assumed_context_notice(ContextSource::Provider)
                .is_none()
        );
        // Cloud table entries come from vendor docs, not a guess.
        let cloud = KodaConfig::default_for_testing(ProviderType::Anthropic);
        assert!(
            cloud
                .assumed_context_notice(ContextSource::Lookup)
                .is_none()
        );
    }

    #[test]
    fn test_provider_from_url_llama_cpp() {
        for url in ["http://localhost:8080/v1", "http://127.0.0.1:8080/v1"] {
            assert_eq!(
                ProviderType::from_url_or_name(url, None),
                ProviderType::LlamaCpp,
                "{url}"
            );
        }
        // Other localhost ports keep the LM Studio default.
        assert_eq!(
            ProviderType::from_url_or_name("http://127.0.0.1:8085/v1", None),
            ProviderType::LMStudio
        );
    }

    #[test]
    fn test_provider_from_url_gemini() {
        assert_eq!(
            ProviderType::from_url_or_name(
                "https://generativelanguage.googleapis.com/v1beta",
                None
            ),
            ProviderType::Gemini
        );
    }

    #[test]
    fn test_provider_from_url_groq() {
        assert_eq!(
            ProviderType::from_url_or_name("https://api.groq.com/openai/v1", None),
            ProviderType::Groq
        );
    }

    #[test]
    fn test_provider_from_url_grok() {
        assert_eq!(
            ProviderType::from_url_or_name("https://api.x.ai/v1", None),
            ProviderType::Grok
        );
    }

    #[test]
    fn test_provider_from_url_deepseek() {
        assert_eq!(
            ProviderType::from_url_or_name("https://api.deepseek.com/v1", None),
            ProviderType::DeepSeek
        );
    }

    #[test]
    fn test_provider_from_url_mistral() {
        assert_eq!(
            ProviderType::from_url_or_name("https://api.mistral.ai/v1", None),
            ProviderType::Mistral
        );
    }

    #[test]
    fn test_provider_from_url_openrouter() {
        assert_eq!(
            ProviderType::from_url_or_name("https://openrouter.ai/api/v1", None),
            ProviderType::OpenRouter
        );
    }

    #[test]
    fn test_provider_from_url_together() {
        assert_eq!(
            ProviderType::from_url_or_name("https://api.together.xyz/v1", None),
            ProviderType::Together
        );
    }

    #[test]
    fn test_provider_from_url_fireworks() {
        assert_eq!(
            ProviderType::from_url_or_name("https://api.fireworks.ai/inference/v1", None),
            ProviderType::Fireworks
        );
    }

    // ── Name alias coverage (remaining aliases) ─────────────────────────

    #[test]
    fn test_provider_name_aliases_extended() {
        let cases = [
            ("ollama", ProviderType::Ollama),
            ("deepseek", ProviderType::DeepSeek),
            ("mistral", ProviderType::Mistral),
            ("minimax", ProviderType::MiniMax),
            ("openrouter", ProviderType::OpenRouter),
            ("together", ProviderType::Together),
            ("fireworks", ProviderType::Fireworks),
            ("vllm", ProviderType::Vllm),
            ("llama-cpp", ProviderType::LlamaCpp),
            ("llamacpp", ProviderType::LlamaCpp),
            ("llama.cpp", ProviderType::LlamaCpp),
            ("LLAMA-CPP", ProviderType::LlamaCpp),
            ("groq", ProviderType::Groq),
        ];
        for (name, expected) in cases {
            assert_eq!(
                ProviderType::from_url_or_name("", Some(name)),
                expected,
                "alias '{name}' failed"
            );
        }
    }

    // ── requires_api_key ───────────────────────────────────────────────

    #[test]
    fn test_requires_api_key_local_providers() {
        // Local providers don't require an API key
        assert!(!ProviderType::LMStudio.requires_api_key());
        assert!(!ProviderType::Ollama.requires_api_key());
        assert!(!ProviderType::Vllm.requires_api_key());
        assert!(!ProviderType::LlamaCpp.requires_api_key());
    }

    #[test]
    fn test_requires_api_key_cloud_providers() {
        assert!(ProviderType::Anthropic.requires_api_key());
        assert!(ProviderType::OpenAI.requires_api_key());
        assert!(ProviderType::Gemini.requires_api_key());
        assert!(ProviderType::Groq.requires_api_key());
        assert!(ProviderType::Grok.requires_api_key());
    }

    // ── ModelSettings::defaults_for ─────────────────────────────────────

    #[test]
    fn test_model_settings_defaults_anthropic_leave_max_tokens_to_the_provider() {
        let s = ModelSettings::defaults_for("claude-opus-5", &ProviderType::Anthropic);
        assert!(s.max_tokens.is_none(), "the provider applies its own");
        assert_eq!(s.model, "claude-opus-5");
        assert!(s.temperature.is_none());
    }

    #[test]
    fn test_model_settings_defaults_openai_no_max_tokens() {
        let s = ModelSettings::defaults_for("gpt-4o", &ProviderType::OpenAI);
        assert!(s.max_tokens.is_none(), "OpenAI should use provider default");
        assert_eq!(s.model, "gpt-4o");
    }

    // ── builtin_agents ─────────────────────────────────────────────────

    #[test]
    fn test_builtin_agents_is_not_empty() {
        let agents = KodaConfig::builtin_agents();
        assert!(!agents.is_empty(), "builtin_agents should not be empty");
    }

    #[test]
    fn test_builtin_agents_contains_core_agents() {
        let agents = KodaConfig::builtin_agents();
        let names: Vec<&str> = agents.iter().map(|(name, _)| name.as_str()).collect();
        assert!(names.contains(&"task"), "should have 'task' agent");
        assert!(names.contains(&"explore"), "should have 'explore' agent");
    }

    // ── load_agent_json ───────────────────────────────────────────────────

    #[test]
    fn test_load_agent_json_returns_raw_options() {
        // Built-in agents must not hardcode a model or provider so that
        // sub-agent dispatch can inherit these from the parent session.
        let tmp = tempfile::TempDir::new().unwrap();
        for name in ["explore", "task"] {
            let raw = KodaConfig::load_agent_json(tmp.path(), name)
                .unwrap_or_else(|e| panic!("load_agent_json({name}) failed: {e}"));
            assert!(
                raw.model.is_none(),
                "built-in agent '{name}' must not hardcode a model — \
                 set it in the agent JSON if you need a provider-specific default"
            );
            assert!(
                raw.provider.is_none(),
                "built-in agent '{name}' must not hardcode a provider"
            );
        }
    }

    #[test]
    fn test_load_agent_json_project_override_preserves_option() {
        // A project-local agent that explicitly sets a model must preserve it.
        let tmp = tempfile::TempDir::new().unwrap();
        let agents_dir = tmp.path().join(".koda/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(
            agents_dir.join("myscout.json"),
            r#"{"name":"myscout","system_prompt":"scout","model":"claude-haiku-5-5"}"#,
        )
        .unwrap();
        let raw = KodaConfig::load_agent_json(tmp.path(), "myscout").unwrap();
        assert_eq!(raw.model.as_deref(), Some("claude-haiku-5-5"));
    }

    // ── sub-agent model inheritance ───────────────────────────────────────

    /// Simulate the dispatch logic: a parent on Gemini with a specific model
    /// should be fully inherited by a sub-agent that sets neither provider nor model.
    #[test]
    fn test_sub_agent_inherits_parent_provider_and_model() {
        let tmp = tempfile::TempDir::new().unwrap();

        // Parent is on Gemini with a specific model
        let parent = KodaConfig::default_for_testing(ProviderType::Gemini).with_overrides(
            None,
            Some("gemini-2.0-flash".to_string()),
            None,
        );

        // Load explore and apply the inheritance logic from sub_agent_dispatch
        let raw = KodaConfig::load_agent_json(tmp.path(), "explore").unwrap();
        let mut cfg = KodaConfig::load(tmp.path(), "explore").unwrap();

        // Mirrors sub_agent_dispatch: inherit everything when agent sets no provider
        let agent_has_own_provider = raw.provider.is_some() || raw.base_url.is_some();
        if !agent_has_own_provider {
            let model_override = raw.model.is_none().then(|| parent.model.clone());
            cfg = cfg.with_overrides(
                Some(parent.base_url.clone()),
                model_override,
                Some(parent.provider_type.to_string()),
            );
        }

        assert_eq!(
            cfg.provider_type,
            ProviderType::Gemini,
            "provider must be inherited"
        );
        assert_eq!(
            cfg.model, "gemini-2.0-flash",
            "model must be inherited from parent"
        );
    }

    /// A sub-agent with its own provider must keep its routing even when the
    /// parent uses a different provider — the JSON opt-in wins. Only the
    /// user's own agent files can name one.
    #[test]
    fn test_sub_agent_own_provider_is_not_overridden() {
        // Nextest runs each test in its own process, so moving the config
        // directory here reaches no other test.
        let tmp = tempfile::TempDir::new().unwrap();
        let xdg = tmp.path().join("xdg");
        crate::runtime_env::set("XDG_CONFIG_HOME", xdg.display().to_string());
        let agents_dir = xdg.join("koda/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        // Agent explicitly sets its own provider (e.g. a mock / local specialist)
        std::fs::write(
            agents_dir.join("local-scout.json"),
            r#"{"name":"local-scout","system_prompt":"s","provider":"lmstudio","base_url":"http://localhost:1234/v1"}"#,
        )
        .unwrap();

        let parent = KodaConfig::default_for_testing(ProviderType::Gemini).with_overrides(
            None,
            Some("gemini-2.0-flash".to_string()),
            None,
        );

        let raw = KodaConfig::load_agent_json(tmp.path(), "local-scout").unwrap();
        let mut cfg = KodaConfig::load(tmp.path(), "local-scout").unwrap();

        let agent_has_own_provider = raw.provider.is_some() || raw.base_url.is_some();
        if !agent_has_own_provider {
            let model_override = raw.model.is_none().then(|| parent.model.clone());
            cfg = cfg.with_overrides(
                Some(parent.base_url.clone()),
                model_override,
                Some(parent.provider_type.to_string()),
            );
        }

        // Agent's own provider must be preserved
        assert_eq!(cfg.provider_type, ProviderType::LMStudio);
        assert_ne!(
            cfg.provider_type,
            ProviderType::Gemini,
            "parent provider must not bleed into agent with explicit provider"
        );
        crate::runtime_env::remove("XDG_CONFIG_HOME");
    }

    /// A sub-agent that explicitly sets its own model must keep it even when
    /// the parent has a different model — the JSON preference wins.
    #[test]
    fn test_sub_agent_explicit_model_is_not_overridden() {
        let tmp = tempfile::TempDir::new().unwrap();
        let agents_dir = tmp.path().join(".koda/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        // Agent sets model preference but no explicit provider
        std::fs::write(
            agents_dir.join("specialist.json"),
            r#"{"name":"specialist","system_prompt":"s","model":"gemini-2.5-flash"}"#,
        )
        .unwrap();

        let parent = KodaConfig::default_for_testing(ProviderType::Gemini).with_overrides(
            None,
            Some("gemini-2.0-flash-lite".to_string()),
            None,
        );

        let raw = KodaConfig::load_agent_json(tmp.path(), "specialist").unwrap();
        let mut cfg = KodaConfig::load(tmp.path(), "specialist").unwrap();

        let agent_has_own_provider = raw.provider.is_some() || raw.base_url.is_some();
        if !agent_has_own_provider {
            let model_override = raw.model.is_none().then(|| parent.model.clone());
            cfg = cfg.with_overrides(
                Some(parent.base_url.clone()),
                model_override,
                Some(parent.provider_type.to_string()),
            );
        }

        // Provider inherited, but agent's own model is kept
        assert_eq!(cfg.provider_type, ProviderType::Gemini);
        assert_eq!(
            cfg.model, "gemini-2.5-flash",
            "agent's explicit model must not be overridden by parent"
        );
    }

    // ── #1246: agent JSON `trust` field ─────────────────────────────────────────
    //
    // Pre-#1246 every agent silently got `TrustMode::Auto` regardless
    // of what the JSON intended; `cfg.trust` was a hardcoded constant
    // in `KodaConfig::load`. Tests below pin the new contract:
    //   * `"trust": "plan"` parses to `TrustMode::Plan`
    //   * Absent field defaults to `TrustMode::Auto` (back-compat)
    //   * Unknown string falls back to `TrustMode::Auto` (forgiveness)
    //   * Built-in `explore` declares `"plan"` (the whole
    //     reason this field exists)

    /// Helper: write an agent JSON to a temp dir and load it.
    /// Centralizes the boilerplate so each test below is one assertion
    /// and one tiny JSON literal — the rest is shared scaffolding.
    fn load_with_trust_field(trust_json_value: &str) -> KodaConfig {
        let tmp = tempfile::TempDir::new().unwrap();
        let agents_dir = tmp.path().join(".koda/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        // `trust_json_value` is the literal that goes in the JSON; pass
        // an empty string to omit the field entirely (back-compat path).
        let trust_field = if trust_json_value.is_empty() {
            String::new()
        } else {
            format!(",\n            {trust_json_value}")
        };
        let agent_json = format!(
            r#"{{
            "name": "trusttest",
            "system_prompt": "test",
            "model": "gpt-4o-mini"{trust_field}
        }}"#
        );
        std::fs::write(agents_dir.join("trusttest.json"), agent_json).unwrap();
        KodaConfig::load(tmp.path(), "trusttest").expect("load failed")
    }

    #[test]
    fn agent_json_trust_plan_loads_as_plan() {
        // The whole point of #1246: an agent that declares `"plan"` in
        // JSON gets `TrustMode::Plan` on its `KodaConfig`. The dispatch
        // layer's `derive_child_trust(parent, declared)` then clamps
        // to `min(parent, Plan) == Plan` for every parent (Plan is the
        // strictest mode), giving the agent kernel-enforced read-only
        // semantics regardless of how the parent is configured.
        let cfg = load_with_trust_field(r#""trust": "plan""#);
        assert_eq!(
            cfg.trust,
            crate::trust::TrustMode::Plan,
            "agent JSON `\"trust\": \"plan\"` must produce TrustMode::Plan"
        );
    }

    #[test]
    fn agent_json_trust_safe_is_gone_and_loads_as_plan() {
        // Safe was removed in 0.8.0. An agent still declaring it gets the
        // side that can't change anything, with a warning, like any
        // unknown mode.
        let cfg = load_with_trust_field(r#""trust": "safe""#);
        assert_eq!(cfg.trust, crate::trust::TrustMode::Plan);
    }

    #[test]
    fn agent_json_trust_auto_loads_as_auto() {
        // Auto is allowed but should be rare for sub-agents (they
        // usually want least-privilege). `derive_child_trust(parent,
        // Auto)` clamps to `min(parent, Auto) = parent`, so this
        // effectively means "inherit parent's runtime trust unchanged."
        // Pinned so a future "forbid Auto in agent JSON" decision is
        // an active, visible code change.
        let cfg = load_with_trust_field(r#""trust": "auto""#);
        assert_eq!(cfg.trust, crate::trust::TrustMode::Auto);
    }

    #[test]
    fn agent_json_trust_field_absent_defaults_to_auto() {
        // An agent JSON that names no mode runs in Auto, clamped by the
        // session's mode.
        let cfg = load_with_trust_field("");
        assert_eq!(cfg.trust, crate::trust::TrustMode::Auto);
    }

    #[test]
    fn agent_json_trust_unknown_string_falls_back_to_plan_not_panic() {
        // Forgiveness policy: a typo in the JSON shouldn't brick the
        // agent. Falls back to Plan (the side that can't change anything)
        // and emits a `tracing::warn!` for discoverability. Same
        // forgiveness policy as the rest of the agent loader (e.g. an
        // unknown `model` falls back to provider default, not a hard error).
        let cfg = load_with_trust_field(r#""trust": "super-secret-mode""#);
        assert_eq!(
            cfg.trust,
            crate::trust::TrustMode::Plan,
            "unknown trust string must fall back to Plan, not panic or error"
        );
    }

    #[test]
    fn builtin_explore_agent_declares_trust_plan() {
        // Load-bearing assertion of #1246: the `explore` built-in
        // agent declares `"trust": "plan"` so it gets kernel-enforced
        // read-only via the sandbox — strictly stronger than the
        // soft `disallowed_tools` gate that was the only protection
        // pre-#1246. If a future refactor accidentally drops the
        // `"trust"` field from explore.json, this test fails loudly
        // (because the load defaults back to Auto).
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg = KodaConfig::load(tmp.path(), "explore").expect("load explore failed");
        assert_eq!(
            cfg.trust,
            crate::trust::TrustMode::Plan,
            "explore.json must declare `\"trust\": \"plan\"` so the agent gets \
             kernel-enforced read-only via the sandbox"
        );
    }

    #[test]
    fn builtin_default_agent_does_not_declare_plan() {
        // Negative regression: the `default` (top-level koda) agent
        // must NOT declare `"trust": "plan"` — it's the main agent
        // and needs to be able to write. If someone copy-pastes the
        // explore.json `"trust": "plan"` line into default.json by
        // accident, the entire main session would land in Plan and
        // every write tool would be blocked. This test catches that
        // class of mistake before it ships.
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg = KodaConfig::load(tmp.path(), "default").expect("load default failed");
        assert_ne!(
            cfg.trust,
            crate::trust::TrustMode::Plan,
            "default agent (top-level koda) must NOT be Plan — it needs to write"
        );
    }

    #[test]
    fn agent_json_trust_interacts_with_derive_child_trust_correctly() {
        // **End-to-end pin** of the property #1246 unlocks: a sub-agent
        // declaring `"trust": "plan"` ends up with `TrustMode::Plan`
        // EVEN WHEN the parent is in `Auto` (the most permissive mode).
        // This is the load-bearing invariant for the parallel-fan-out
        // story: a parent that's been YOLO'd into Auto can still spawn
        // N read-only `explore` sub-agents and trust that none of them
        // can mutate anything — because `derive_child_trust(Auto, Plan)`
        // returns `Plan` (the strictly-narrower mode wins).
        //
        // If `derive_child_trust`'s contract ever flips to widening,
        // OR if the agent loader stops feeding `cfg.trust` through it,
        // OR if Plan loses its `< Auto` ordering, this test
        // fails. That's the whole defense for the parallel-fan-out
        // claim.
        use crate::trust::{TrustMode, derive_child_trust};
        let cfg = load_with_trust_field(r#""trust": "plan""#);
        let parent_runtime = TrustMode::Auto;
        let effective = derive_child_trust(parent_runtime, cfg.trust);
        assert_eq!(
            effective,
            TrustMode::Plan,
            "declared `Plan` must survive against any parent runtime — \
             this is the parallel-fan-out invariant"
        );
    }
}
