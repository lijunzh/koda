//! Koda's config file, `~/.config/koda/config.toml`: reading it, checking
//! it and editing it in place.
//!
//! Codex keeps its settings in `$CODEX_HOME/config.toml`
//! (`codex-rs/config`), and Koda follows it: one file a person can read and
//! edit, holding the model choice, each provider's endpoint and the MCP
//! servers. Secrets stay out of it (the keystore and the environment hold
//! them), and so does state (the database holds it).
//!
//! - **Reading** ([`ConfigFile::load`]) gives the typed [`ConfigToml`], the
//!   file's version and the keys Koda doesn't know. A file that isn't valid
//!   TOML, or has a value of the wrong type, is an error that names the line
//!   and column. A missing file is an empty config.
//! - **Unknown keys are loaded past, and reported** ([`Loaded::unknown_keys`])
//!   so a typo can't silently do nothing. Codex ignores them; Koda warns.
//! - **Editing** ([`ConfigFile::edit`]) changes keys with `toml_edit`, so
//!   comments, order and formatting survive, as Codex's `ConfigEditsBuilder`
//!   does. A batch is applied whole or not at all, refused if the result
//!   wouldn't load or adds a key Koda doesn't know, and refused if the file
//!   changed since the caller read `expected_version`.
//! - **Writes are atomic and private:** a temporary file in the same folder,
//!   renamed over the old one, created owner-only (0600 on Unix), since an
//!   MCP server's `env` can carry a token. Codex's `config.toml` ends up the
//!   same way through `write_atomically`.
//! - **Versions** are `sha256:` of the parsed values, as Codex's
//!   `version_for_toml`: reformatting or a comment doesn't change one.
//!
//! This crate knows nothing of the rest of Koda: the host maps
//! [`ConfigToml`] to the client protocol and to what threads run with.
//!
//! **Versioning:** published so that `cargo install koda-cli` builds. It
//! follows koda-cli's version, and its Rust API makes no semver promise of
//! its own: any release may change it. The Koda crates pin each other
//! exactly, so every koda-cli builds against the crates it shipped with.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use sha2::{Digest, Sha256};
use toml_edit::{DocumentMut, Item, TableLike};

mod mcp_json;
pub mod runtime_env;

pub use mcp_json::mcp_config_overrides;
/// The values of a file or of `-c`, as [`Loaded`] has them.
pub use toml::Table;

/// The folder `notes_vault` names: `~` and `~/…` are under the home
/// folder, and anything else must be absolute. Whether the folder exists is
/// the caller's to check; a relative path is refused, since it would mean a
/// different folder in each project.
pub fn resolve_notes_vault(value: &str) -> Result<PathBuf, String> {
    expand_notes_vault(value, runtime_env::get("HOME").as_deref())
}

fn expand_notes_vault(value: &str, home: Option<&str>) -> Result<PathBuf, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("notes_vault is empty; remove the key to unset it".into());
    }
    let path = match value.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            let home = home.ok_or("notes_vault starts with ~, but HOME isn't set")?;
            PathBuf::from(home).join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(value),
    };
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(format!(
            "notes_vault {value:?} isn't an absolute path (or one starting with ~/)"
        ))
    }
}

/// Koda's folder: `$XDG_CONFIG_HOME/koda`, else `~/.config/koda`, else
/// `%APPDATA%\koda` on Windows. The config file, the database and the TUI's
/// own files live in it, as Codex keeps its files under `$CODEX_HOME`
/// (`codex-utils-home-dir`). Read through [`runtime_env`], so tests can
/// point it at a scratch folder without touching the process environment.
pub fn config_dir() -> std::io::Result<PathBuf> {
    // Empty counts as unset, and a relative one is ignored, as the XDG
    // specification has it: the database, keys included, would be made in
    // whatever folder Koda runs in.
    let base = runtime_env::get("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|folder| folder.is_absolute())
        .or_else(|| runtime_env::get("HOME").map(|h| PathBuf::from(h).join(".config")))
        .or({
            #[cfg(windows)]
            {
                runtime_env::get("APPDATA").map(PathBuf::from)
            }
            #[cfg(not(windows))]
            {
                None
            }
        })
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Cannot determine config directory (set XDG_CONFIG_HOME, HOME, or APPDATA)",
            )
        })?;
    Ok(base.join("koda"))
}

/// The file's name in Koda's config folder.
pub const FILE_NAME: &str = "config.toml";

/// The settings the file holds, in Codex's key names.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConfigToml {
    /// The model a new thread starts with: an alias such as
    /// `claude-opus`, which follows its line, or a model id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The provider a new thread starts with, such as `anthropic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    /// The reasoning effort a new thread asks for, as `--reasoning-effort`
    /// gives it (Claude: `low` to `max`; other servers take it as sent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_reasoning_effort: Option<String>,
    /// The context window to assume, in tokens, as
    /// `--max-context-tokens` pins it: for a server that doesn't report
    /// its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_context_window: Option<u64>,
    /// The most tokens a reply may use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_max_output_tokens: Option<u32>,
    /// The sampling temperature (0.0 to 2.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_temperature: Option<f64>,
    /// A thinking budget in tokens, for Gemini models. Claude models take an
    /// effort instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_thinking_budget: Option<u32>,
    /// The agent new threads run, as `--agent` gives it: a built-in, or a
    /// JSON file in the project's `.koda/agents/` or Koda's `agents/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Context used, in percent, past which a turn compacts after its
    /// final reply (1 to 100); 0 or none turns it off, as in Codex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_post_turn_compact_threshold_percent: Option<u8>,
    /// Tokens at which a turn compacts its conversation, as Codex's
    /// `model_auto_compact_token_limit`; never past 90% of the window. Unset,
    /// Koda compacts at 85% of the window ("Auto" in the app's Context card).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_auto_compact_token_limit: Option<u64>,
    /// Whether a mentioned file (`@path`) is sent with its contents, as
    /// Claude Code sends it; `false` sends only the path, for the model to
    /// read, as Codex does. On when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_mentions: Option<bool>,
    /// Whether the model adds Koda's attribution to the commits and pull
    /// requests it makes (`Co-authored-by: Koda <…>`, and a line in the pull
    /// request), as Codex adds its own when `commit_attribution_enabled` is
    /// on. On when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_attribution: Option<bool>,
    /// Whether the model has its goal tools (`GetGoal`, `CreateGoal`,
    /// `UpdateGoal`) and Koda keeps an active goal going, as Codex's goals
    /// feature. On when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goals: Option<bool>,
    /// Search through the shell as Claude Code does: `grep` and `find` run
    /// the ugrep and bfs built into `koda`, and the `Grep`, `Glob` and
    /// `List` tools are left out. On when unset; `false` brings the tools
    /// back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_search: Option<bool>,
    /// Suggest the user's next prompt after each of their turns, as Claude
    /// Code's prompt suggestions: one short request on the turn's
    /// conversation, which the desktop app shows as gray text in the empty
    /// prompt box. On when unset. Read as a thread starts or resumes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_suggestions: Option<bool>,
    /// Who answers when a command asks to leave the sandbox, or could lose
    /// work: a second model (`auto_review`, when unset) or you (`user`).
    /// Codex's key and values. Only a thread on a Claude model has the
    /// second model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvals_reviewer: Option<ApprovalsReviewer>,
    /// Who decides a goal is achieved: the working model (`self`, Codex's
    /// way, when unset) or a check after each turn (`evaluator`, Claude
    /// Code's way).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_judge: Option<GoalJudge>,
    /// Minutes a goal waits on running background work before Koda
    /// checks in on it, as Claude Code's `CLAUDE_CODE_GOAL_CHECKIN_MINUTES`:
    /// later check-ins wait twice as long, up to four times this. `0` turns
    /// check-ins off. 30 when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_checkin_minutes: Option<u64>,
    /// The most tokens any goal may use, and the budget of a goal set
    /// without one, as Codex's `max_goal_token_budget`. Unset: no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_goal_token_budget: Option<u64>,
    /// Minutes a background command may run in a thread nobody attends
    /// (`koda exec`), as Claude Code's time limit for background commands
    /// in `claude -p`: the model's `timeout` asks for another, up to two
    /// hours. `0` turns the limit off. 10 when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_time_limit_minutes: Option<u64>,
    /// The model `/review` runs on, as Codex's `review_model`: an id or an
    /// alias, on the thread's provider. The thread's own model when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_model: Option<String>,
    /// Instructions added to the end of the system prompt, as Codex's
    /// `developer_instructions` adds a developer message. For a thread's
    /// own rules, set per thread with `thread/start`'s `config` (a side
    /// conversation's are).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub developer_instructions: Option<String>,
    /// Tokens one turn may spend, sub-agents and compaction included,
    /// counted as Codex counts a goal's: input not read from the cache, plus
    /// output. Near it the model is told to wrap up; at it the turn stops
    /// before its next model call, as Claude Code's `--max-budget-usd`
    /// stops a run. At least 20,000, the Claude API's smallest task budget.
    /// No limit when unset.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "turn_token_budget"
    )]
    pub turn_token_budget: Option<u64>,
    /// `WebSearch` calls a thread may make, shared by every agent in it,
    /// as Claude Code's `CLAUDE_CODE_MAX_WEB_SEARCHES_PER_SESSION`: past
    /// it the tool answers without searching and tells the model to go on
    /// with what it has. 200 when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_web_searches_per_thread: Option<u32>,
    /// `WebSearch` calls the thread's budget gets back per hour, as
    /// Claude Code's `CLAUDE_CODE_WEB_SEARCH_REFILLS_PER_HOUR`. 100 when
    /// unset in a thread a person attends; 0 (no refill) in one nobody
    /// does (`koda exec`), as in `claude -p`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search_refills_per_hour: Option<u32>,
    /// How long a request waits for a client on the shared server
    /// (`koda serve`): an approval, a question or the loop cap that no client
    /// answers in this many seconds is answered no. 86,400 (a day) when
    /// unset. `koda serve --stdio` and the TUI answer their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_wait_timeout_secs: Option<u64>,
    /// How long a thread on the shared server (`koda serve`) stays open
    /// with no client and nothing running (no turn, no request waiting, no
    /// background agent or command), as Codex's `thread_unload_delay_secs`:
    /// closing it stops its goal. 60 when unset, as in Codex; an always-on
    /// machine whose goal runs unwatched sets it far higher.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_unload_delay_secs: Option<u64>,
    /// How long the shared server (`koda serve`), making way for a newer
    /// Koda with `afterTurns`, waits for its threads' background agents
    /// and commands, as Codex's daemon's `shutdownGraceSeconds`: 60 when
    /// unset, 0 to 300, and `koda serve` doesn't start with another value.
    /// Running turns are waited for as long as they take whatever it says;
    /// 0 stops as soon as they have ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shutdown_grace_secs: Option<u64>,
    /// What the model takes besides text, replacing Koda's table for it:
    /// for a local vision model, say, `["text", "image"]`. Codex keeps the
    /// same on each model as `input_modalities`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_input_modalities: Option<Vec<InputModality>>,
    /// The mode a new thread starts in, as `--mode` gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<TrustMode>,
    /// The local provider `--oss` uses, as Codex's `oss_provider`:
    /// `llama-cpp` (the default; Koda starts and stops its server),
    /// `lm-studio` or `ollama`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oss_provider: Option<String>,
    /// The model `--oss` runs on llama.cpp, as a Hugging Face
    /// `<repo>:<quant>` such as `LiquidAI/LFM3-1.7B-GGUF:Q4_K_M`. Unset,
    /// Koda picks by the machine's memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oss_model: Option<String>,
    /// Whether `--oss` refuses to start a model while the GPU is busy
    /// (another model server, a model loaded in LM Studio, or the GPU in
    /// use). On when unset; macOS only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oss_check_gpu: Option<bool>,
    /// Settings per provider, by provider id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_providers: BTreeMap<String, ModelProviderToml>,
    /// The MCP servers every new thread starts, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp_servers: BTreeMap<String, McpServerToml>,
    /// The TUI's own settings, read by the TUI from its machine's file.
    #[serde(default, skip_serializing_if = "TuiToml::is_empty")]
    pub tui: TuiToml,
    /// What sandboxed commands may do beyond Koda's defaults.
    #[serde(default, skip_serializing_if = "SandboxToml::is_empty")]
    pub sandbox: SandboxToml,
    /// `[folder_access]`: private folders and files by their path (`~/` is the
    /// home folder), closed to every thread whose project doesn't open them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub folder_access: BTreeMap<String, FolderAccess>,
    /// `[mac_apps]`: which of the Mac's own apps threads may read.
    #[serde(default, skip_serializing_if = "MacAppsToml::is_empty")]
    pub mac_apps: MacAppsToml,
    /// A folder for a log file, `koda.log`, as Codex's `log_dir`: set, Koda
    /// also writes its log there, at `RUST_LOG`'s level. `~/` is the home
    /// folder; a relative path is under Koda's config folder. Unset, the
    /// log database is the only log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_dir: Option<String>,
    /// The user's notes vault: a folder of notes (an Obsidian vault, say)
    /// that threads in any project are told about, to search before asking
    /// about something the user may have written down. An absolute path, or
    /// one starting with `~/` for the home folder ([`resolve_notes_vault`]).
    /// Writing there asks first, and a "this thread" answer covers the
    /// whole vault for the rest of the thread. Unset by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_vault: Option<String>,
    /// Memories Koda generates from past threads, as Codex's `[memories]`.
    #[serde(default, skip_serializing_if = "MemoriesToml::is_empty")]
    pub memories: MemoriesToml,
}

/// `[memories]`: the background pipeline that turns past threads into
/// memory, after Codex's `MemoriesToml` (`codex-rs/config/src/types.rs`),
/// with Koda's "thread" where Codex says "rollout".
///
/// Codex turns the pipeline on with `[features] memories` and then
/// generates and uses memories unless these say otherwise. Koda has no
/// features table, so `generate_memories` and `use_memories` are the
/// switches, and both are off when unset.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoriesToml {
    /// Whether past threads are extracted from in the background. Off
    /// when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generate_memories: Option<bool>,
    /// Whether generated memory is given to new threads. Off when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_memories: Option<bool>,
    /// The most thread summaries a consolidation takes (1 to 4096).
    /// 256 when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_raw_memories_for_consolidation: Option<usize>,
    /// Days since a summary was last used, or since its thread changed
    /// when it never was, past which it is dropped (0 to 365). 30 when
    /// unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_unused_days: Option<i64>,
    /// How many days back a thread may have last changed and still be
    /// extracted from (0 to 90), Codex's `max_rollout_age_days`. 10 when
    /// unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_thread_age_days: Option<i64>,
    /// The most threads one pass extracts from (1 to 128), Codex's
    /// `max_rollouts_per_startup`. 2 when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_threads_per_startup: Option<usize>,
    /// Hours a thread must have been left alone before it is extracted
    /// from (1 to 48), Codex's `min_rollout_idle_hours`. 6 when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_thread_idle_hours: Option<i64>,
    /// The model extraction runs on: an id or an alias, on the provider of
    /// the thread whose turn starts the pass. That thread's own model
    /// when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extract_model: Option<String>,
    /// The model consolidation runs on, named the same way. The thread's
    /// own model when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consolidation_model: Option<String>,
    /// Koda's own. Minutes Koda must have had no turn running before a
    /// pass runs on a local model (1 to 1440): a local server answers one
    /// request at a time, so a pass there waits until nobody is using it.
    /// 15 when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_idle_minutes: Option<u64>,
}

impl MemoriesToml {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// `[memories]` with its defaults and limits applied, as Codex's
/// `MemoriesConfig`: a value outside its range is brought to the nearest
/// end of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoriesConfig {
    /// Whether past threads are extracted from.
    pub generate_memories: bool,
    /// Whether generated memory is given to new threads.
    pub use_memories: bool,
    /// The most thread summaries a consolidation takes.
    pub max_raw_memories_for_consolidation: usize,
    /// Days unused before a summary is dropped.
    pub max_unused_days: i64,
    /// How many days back a thread may have last changed.
    pub max_thread_age_days: i64,
    /// The most threads one pass extracts from.
    pub max_threads_per_startup: usize,
    /// Hours a thread must have been left alone.
    pub min_thread_idle_hours: i64,
    /// The extraction model, if one is named.
    pub extract_model: Option<String>,
    /// The consolidation model, if one is named.
    pub consolidation_model: Option<String>,
    /// How long Koda must have had no turn running before a pass runs on
    /// a local model.
    pub local_idle: std::time::Duration,
}

impl MemoriesConfig {
    /// `max_threads_per_startup` when unset, Codex's default.
    pub const DEFAULT_MAX_THREADS_PER_STARTUP: usize = 2;
    /// `max_thread_age_days` when unset, Codex's default.
    pub const DEFAULT_MAX_THREAD_AGE_DAYS: i64 = 10;
    /// `min_thread_idle_hours` when unset, Codex's default.
    pub const DEFAULT_MIN_THREAD_IDLE_HOURS: i64 = 6;
    /// `max_raw_memories_for_consolidation` when unset, Codex's default.
    pub const DEFAULT_MAX_RAW_MEMORIES_FOR_CONSOLIDATION: usize = 256;
    /// `max_unused_days` when unset, Codex's default.
    pub const DEFAULT_MAX_UNUSED_DAYS: i64 = 30;
    /// `local_idle_minutes` when unset.
    pub const DEFAULT_LOCAL_IDLE_MINUTES: u64 = 15;
}

impl Default for MemoriesConfig {
    fn default() -> Self {
        Self {
            generate_memories: false,
            use_memories: false,
            max_raw_memories_for_consolidation: Self::DEFAULT_MAX_RAW_MEMORIES_FOR_CONSOLIDATION,
            max_unused_days: Self::DEFAULT_MAX_UNUSED_DAYS,
            max_thread_age_days: Self::DEFAULT_MAX_THREAD_AGE_DAYS,
            max_threads_per_startup: Self::DEFAULT_MAX_THREADS_PER_STARTUP,
            min_thread_idle_hours: Self::DEFAULT_MIN_THREAD_IDLE_HOURS,
            extract_model: None,
            consolidation_model: None,
            local_idle: std::time::Duration::from_secs(Self::DEFAULT_LOCAL_IDLE_MINUTES * 60),
        }
    }
}

impl From<MemoriesToml> for MemoriesConfig {
    fn from(toml: MemoriesToml) -> Self {
        let defaults = Self::default();
        let named = |model: Option<String>| {
            model
                .map(|model| model.trim().to_string())
                .filter(|model| !model.is_empty())
        };
        Self {
            generate_memories: toml.generate_memories.unwrap_or(defaults.generate_memories),
            use_memories: toml.use_memories.unwrap_or(defaults.use_memories),
            max_raw_memories_for_consolidation: toml
                .max_raw_memories_for_consolidation
                .unwrap_or(defaults.max_raw_memories_for_consolidation)
                .clamp(1, 4096),
            max_unused_days: toml
                .max_unused_days
                .unwrap_or(defaults.max_unused_days)
                .clamp(0, 365),
            max_thread_age_days: toml
                .max_thread_age_days
                .unwrap_or(defaults.max_thread_age_days)
                .clamp(0, 90),
            max_threads_per_startup: toml
                .max_threads_per_startup
                .unwrap_or(defaults.max_threads_per_startup)
                .clamp(1, 128),
            min_thread_idle_hours: toml
                .min_thread_idle_hours
                .unwrap_or(defaults.min_thread_idle_hours)
                .clamp(1, 48),
            extract_model: named(toml.extract_model),
            consolidation_model: named(toml.consolidation_model),
            local_idle: std::time::Duration::from_secs(
                toml.local_idle_minutes
                    .unwrap_or(Self::DEFAULT_LOCAL_IDLE_MINUTES)
                    .clamp(1, 1440)
                    * 60,
            ),
        }
    }
}

/// `approvals_reviewer`: who answers an approval about a command in Auto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalsReviewer {
    /// A second model looks first, and brings the user in when it holds back
    /// several in a row, as in Claude Code's auto mode and Codex's app.
    #[default]
    AutoReview,
    /// The user.
    User,
}

/// `goal_judge`: who decides a goal is achieved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GoalJudge {
    /// The working model marks it complete with `UpdateGoal` after the
    /// completion audit its continuation asks for, as in Codex.
    #[default]
    #[serde(rename = "self")]
    Model,
    /// After each turn, one more call asks whether the goal holds: met, not
    /// yet (with what remains) or impossible, as Claude Code's `/goal`. The
    /// working model has no say.
    Evaluator,
}

/// What a model takes as input, as Codex's `InputModality`, with PDFs,
/// which Claude takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputModality {
    /// Text.
    Text,
    /// Images.
    Image,
    /// PDF documents.
    Pdf,
}

/// The mode a thread runs in: the protocol's [`TrustMode`], Koda's one
/// trust-mode type.
pub use koda_protocol::state::TrustMode;

/// One provider's settings: `[model_providers.<id>]`, in Codex's names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelProviderToml {
    /// The provider's endpoint, used whenever a thread runs on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Retries a failed request gets after the first try.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_max_retries: Option<u64>,
    /// Retries for a reply whose stream failed partway.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_max_retries: Option<u64>,
    /// Milliseconds a reply may go silent before the connection counts as
    /// lost; 0 turns the limit off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_idle_timeout_ms: Option<u64>,
}

/// `[tui]`: settings the TUI reads from its own machine's file, as Codex's
/// TUI reads its `[tui]` table even against a remote host.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TuiToml {
    /// Colour code blocks and diffs; `false` for plain text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syntax_highlight: Option<bool>,
    /// Desktop notifications or the bell when a turn ends or Koda waits for
    /// you, as Codex's `tui.notifications`: `true` (unset), `false`, or the
    /// events to notify for (`agent-turn-complete`, `approval-requested`,
    /// `user-input-requested`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notifications: Option<Notifications>,
    /// How to notify: `auto` (unset), `osc9`, `osc777` or `bel`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification_method: Option<NotificationMethod>,
    /// When to notify: `unfocused` (unset) or `always`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification_condition: Option<NotificationCondition>,
    /// The view a thread starts in, as Claude Code's `viewMode`: `default`
    /// (unset), `verbose` (every step in full, as Ctrl+O) or `focus` (a
    /// finished turn as its prompt, one line and its answer). `/focus`
    /// saves it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_mode: Option<ViewMode>,
    /// Start the input box with vim editing on, in Insert mode, as Codex's
    /// `tui.vim_mode_default`; off when unset. Each thread's input box
    /// starts so, as Codex's composers do; `/vim` switches it in that box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vim_mode_default: Option<bool>,
}

/// `[tui] view_mode`, as Claude Code's `viewMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    /// A turn's steps folded into rows, its answer in full.
    #[default]
    Default,
    /// Every step in full.
    Verbose,
    /// A finished turn folded to one line between its prompt and answer.
    Focus,
}

/// `[tui] notifications`: all on or off, or the events to notify for, as
/// Codex's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Notifications {
    /// Every event, or none.
    Enabled(bool),
    /// Only these events.
    Custom(Vec<String>),
}

/// `[tui] notification_method`, as Codex's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotificationMethod {
    /// A desktop notification (OSC 9) in Ghostty, iTerm2, Kitty, Warp and
    /// WezTerm; the bell elsewhere.
    #[default]
    Auto,
    /// OSC 9, a desktop notification.
    Osc9,
    /// OSC 777, a desktop notification with a title.
    Osc777,
    /// The bell.
    Bel,
}

/// `[tui] notification_condition`, as Codex's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotificationCondition {
    /// Only while the terminal isn't focused, as far as it reports focus.
    #[default]
    Unfocused,
    /// Whether or not it's focused.
    Always,
}

impl TuiToml {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// `[sandbox]`: what sandboxed commands may do beyond Koda's defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxToml {
    /// macOS: let commands listen on any local port and connect to any
    /// port on localhost, not only the servers Koda started. Codex keeps
    /// the same switch in its permission profiles' `network` table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_local_binding: Option<bool>,
    /// `[sandbox.network]`: which hosts sandboxed commands reach.
    #[serde(default, skip_serializing_if = "SandboxNetworkToml::is_empty")]
    pub network: SandboxNetworkToml,
    /// `[sandbox.commands]`: a repository's folder to the commands that
    /// leave the sandbox there without asking, each word for word
    /// (`git push`) or, ending in ` *`, by its start (`git commit *`).
    /// Claude Code keeps such rules in the project, Codex in a rules file.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub commands: BTreeMap<String, Vec<String>>,
}

/// `[sandbox.network]`, as Codex's permission profiles' `network` table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxNetworkToml {
    /// `[sandbox.network.domains]`: a host pattern (`github.com`,
    /// `*.example.com`) to `"allow"`, reached without asking, or `"deny"`,
    /// refused without asking, as Codex's `network.domains`. Deny wins.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub domains: BTreeMap<String, DomainPermission>,
}

impl SandboxNetworkToml {
    fn is_empty(&self) -> bool {
        self.domains.is_empty()
    }

    /// The patterns set to `"allow"`, and those set to `"deny"`.
    pub fn split(&self) -> (Vec<String>, Vec<String>) {
        let pick = |want: DomainPermission| {
            self.domains
                .iter()
                .filter(|(_, permission)| **permission == want)
                .map(|(pattern, _)| pattern.clone())
                .collect()
        };
        (pick(DomainPermission::Allow), pick(DomainPermission::Deny))
    }
}

/// What `[sandbox.network.domains]` says about a host, as Codex's
/// `NetworkDomainPermission`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DomainPermission {
    /// Reached without asking.
    Allow,
    /// Refused without asking.
    Deny,
}

impl SandboxToml {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// What threads may do with a folder (`[folder_access]`, and a project's own
/// list): `"open"`, `"ask"` or `"deny"`. Later ones are stricter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FolderAccess {
    /// As any folder: for one inside a closed folder, or in a project that
    /// works with one that is closed to the others.
    Open,
    /// Closed, but a project can open it.
    Ask,
    /// Closed for good: no project opens it, and nobody is asked.
    Deny,
}

/// `[mac_apps]`: which of the Mac's own apps threads may read, never write.
/// Nothing when unset.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacAppsToml {
    /// Whether a thread asks before it first reads one of them, for each by itself. On
    /// when unset; an app's own `ask` goes before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<bool>,
    /// `[mac_apps.calendar]`: Calendar.
    #[serde(default, skip_serializing_if = "CalendarToml::is_empty")]
    pub calendar: CalendarToml,
    /// `[mac_apps.mail]`: Mail.
    #[serde(default, skip_serializing_if = "MailToml::is_empty")]
    pub mail: MailToml,
    /// `[mac_apps.messages]`: Messages.
    #[serde(default, skip_serializing_if = "MessagesToml::is_empty")]
    pub messages: MessagesToml,
}

/// `[mac_apps.messages]`: Messages, with all its conversations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessagesToml {
    /// Whether threads may read it. Off when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Whether a thread asks before it first reads it, where that isn't as `[mac_apps]`
    /// says: off once the user allowed it in all threads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<bool>,
}

impl MessagesToml {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// `[mac_apps.mail]`: Mail, and which of its accounts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailToml {
    /// Whether threads may read it. Off when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Whether a thread asks before it first reads it, where that isn't as `[mac_apps]`
    /// says: off once the user allowed it in all threads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<bool>,
    /// The accounts they may read; the others stay out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<MailAccountToml>,
}

/// An account in Mail as the user picked it. Its id finds it; without one, its
/// name and address do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailAccountToml {
    /// The Mac's own name for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Its name.
    pub name: String,
    /// The address it is for.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub address: String,
}

/// `[mac_apps.calendar]`: Calendar, and which of its calendars.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarToml {
    /// Whether threads may read it. Off when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Whether a thread asks before it first reads it, where that isn't as `[mac_apps]`
    /// says: off once the user allowed it in all threads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<bool>,
    /// The calendars they may read; the others stay out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calendars: Vec<CalendarNameToml>,
}

/// A calendar as the user picked it. Its id finds it; without one, its name and
/// account do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarNameToml {
    /// The Mac's own name for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Its name.
    pub name: String,
    /// The account it is in, such as `iCloud`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub account: String,
}

impl MacAppsToml {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

impl MailToml {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

impl CalendarToml {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// One `-c key=value` from the command line: a dotted key and its value,
/// as Codex's `CliConfigOverrides` takes them. They sit over the file for
/// this run and are never written to it.
#[derive(Debug, Clone, PartialEq)]
pub struct Override {
    /// The dotted key path, such as `model_providers.anthropic.base_url`.
    pub key_path: String,
    /// The value.
    pub value: toml::Value,
}

impl Override {
    /// `key_path` set to a JSON value, as a client sends one in
    /// `thread/start`'s `config`, as Codex's `thread/start` takes them.
    /// `null` has no TOML value and is refused.
    pub fn from_json(key_path: &str, value: &JsonValue) -> Result<Self, String> {
        if key_path.is_empty() || key_path.split('.').any(str::is_empty) {
            return Err(format!("{key_path:?} isn't a config key path"));
        }
        let value = toml::Value::try_from(value)
            .map_err(|e| format!("{key_path}: {value} isn't a config value: {e}"))?;
        Ok(Self {
            key_path: key_path.to_string(),
            value,
        })
    }

    /// `key_path` set to `value`, as a flag such as `--effort` sets one.
    pub fn new(key_path: impl Into<String>, value: impl Into<toml::Value>) -> Self {
        Self {
            key_path: key_path.into(),
            value: value.into(),
        }
    }
}

/// Parse `key=value`. The value is read as TOML (`5`, `true`, `"text"`,
/// `["a"]`), and taken as a plain string when it isn't valid TOML, so
/// `-c model=claude-opus` needs no quotes, as in Codex.
pub fn parse_override(raw: &str) -> Result<Override, String> {
    let (key, value) = raw
        .split_once('=')
        .ok_or_else(|| format!("-c {raw:?}: expected key=value"))?;
    let key = key.trim();
    if key.is_empty() || key.split('.').any(str::is_empty) {
        return Err(format!("-c {raw:?}: {key:?} isn't a config key path"));
    }
    let value = value.trim();
    let parsed = toml::from_str::<toml::Table>(&format!("value = {value}"))
        .ok()
        .and_then(|mut t| t.remove("value"))
        .unwrap_or_else(|| toml::Value::String(value.to_string()));
    Ok(Override {
        key_path: key.to_string(),
        value: parsed,
    })
}

/// One MCP server: `[mcp_servers.<name>]`, in Codex's shape. A `command`
/// for a server Koda starts, or a `url` for one it reaches over streamable
/// HTTP. Whether a server makes sense (one transport, a valid name) is the
/// host's to check.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerToml {
    /// The command that starts the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Its arguments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Environment variables set for it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Variables of Koda's own environment it gets too, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_vars: Vec<koda_protocol::mcp::McpServerEnvVar>,
    /// The directory it starts in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The server's URL, for streamable HTTP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The environment variable that holds the bearer token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_token_env_var: Option<String>,
    /// Headers sent with every HTTP request.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub http_headers: BTreeMap<String, String>,
    /// Seconds the server has to start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_timeout_sec: Option<u64>,
    /// Seconds a tool call has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_timeout_sec: Option<u64>,
    /// A thread doesn't start without it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    /// Only these tools are offered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled_tools: Option<Vec<String>>,
    /// These tools are never offered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_tools: Option<Vec<String>>,
    /// The size, in bytes, past which a tool's input schema is shrunk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_input_schema_max_bytes: Option<usize>,
    /// Where the server's tools are left out (`["deferred"]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omit_tools_from: Option<Vec<String>>,
    /// The OAuth scopes `koda mcp login` asks for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<String>>,
}

/// The file as read, with the `-c` values over it.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    /// The settings in force: the file's, with `-c` values over them.
    pub config: ConfigToml,
    /// The `-c` values, as a table: the thread-flags layer.
    pub flags: toml::Table,
    /// Every value in the file, Koda's keys or not.
    pub values: toml::Table,
    /// `sha256:` of [`Self::values`]; pass it back to [`ConfigFile::edit`].
    pub version: String,
    /// Keys Koda doesn't know, dotted (`mcp_servers.notes.timeout`).
    pub unknown_keys: Vec<String>,
    /// Whether the file exists.
    pub exists: bool,
}

impl Loaded {
    /// Every value's dotted key path, as Codex's `config/read` reports
    /// origins: tables are walked, arrays are values.
    pub fn key_paths(&self) -> Vec<String> {
        let mut paths = Vec::new();
        push_key_paths(&self.values, "", &mut paths);
        paths
    }

    /// The dotted key paths `-c` sets.
    pub fn flag_key_paths(&self) -> Vec<String> {
        let mut paths = Vec::new();
        push_key_paths(&self.flags, "", &mut paths);
        paths
    }

    /// `sha256:` of the `-c` values.
    pub fn flags_version(&self) -> String {
        version_of(&self.flags)
    }

    /// The `-c` value at the dotted `key_path`, if `-c` set one.
    pub fn flag_value(&self, key_path: &str) -> Option<&toml::Value> {
        let mut parts = key_path.split('.');
        let mut value = self.flags.get(parts.next()?)?;
        for part in parts {
            value = value.get(part)?;
        }
        Some(value)
    }
}

/// One change: a dotted key path and its new value, `null` to remove it.
/// An object becomes a table; objects inside it become inline tables.
#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    /// The dotted key path, such as `model_providers.anthropic.base_url`.
    pub key_path: String,
    /// The value; `null` removes the key.
    pub value: JsonValue,
}

/// Why the file couldn't be read or changed.
#[derive(Debug)]
pub enum ConfigError {
    /// It couldn't be read or written.
    Io {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        error: std::io::Error,
    },
    /// It isn't valid, or a value has the wrong type. The message names
    /// the line and column.
    Parse {
        /// The file.
        path: PathBuf,
        /// What's wrong, and where.
        message: String,
    },
    /// An edit was refused; the file is unchanged.
    Edit(String),
    /// An edit names a key Koda doesn't know; the file is unchanged.
    UnknownKey(String),
    /// A value over the file, of `-c` or a client's `config`, names a key Koda
    /// doesn't know, or has the wrong type.
    Override(String),
    /// The file changed since the caller read it; nothing was written.
    VersionConflict {
        /// The version the caller read.
        expected: String,
        /// The version on disk now.
        actual: String,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, error } => write!(f, "{}: {error}", path.display()),
            Self::Parse { path, message } => {
                write!(f, "{} isn't valid: {}", path.display(), message.trim_end())
            }
            Self::Edit(message) | Self::Override(message) => f.write_str(message),
            Self::UnknownKey(key) => write!(f, "unknown config key `{key}`"),
            Self::VersionConflict { .. } => {
                f.write_str("the config file changed since it was read; read it again and retry")
            }
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// The config file at one path, with this run's `-c` values.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigFile {
    path: PathBuf,
    overrides: Vec<Override>,
    /// What gave the last of `overrides`, for an error in them.
    given_by: GivenBy,
}

/// Where values over the file come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GivenBy {
    /// `-c` on the command line.
    Flag,
    /// The `config` a client sent with its request.
    Client,
}

impl ConfigFile {
    /// The file at `path`, which needn't exist yet.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            overrides: Vec::new(),
            given_by: GivenBy::Flag,
        }
    }

    /// Lay this run's `-c` values over the file. Each replaces what is at
    /// its key path, a whole table included, and later ones win. Loading
    /// refuses a key Koda doesn't know there, as Codex does; edits still
    /// write only the file.
    pub fn with_overrides(mut self, overrides: Vec<Override>) -> Self {
        self.overrides = overrides;
        self
    }

    /// These overrides with `more` after them, so `more` wins a clash: a
    /// thread's own values over the run's.
    pub fn with_more_overrides(mut self, more: Vec<Override>) -> Self {
        self.overrides.extend(more);
        self
    }

    /// These overrides with those of a client's `config` after them. Whatever is
    /// wrong with them now is the client's: `-c` was read when Koda started.
    pub fn with_client_overrides(self, more: Vec<Override>) -> Self {
        Self {
            given_by: GivenBy::Client,
            ..self.with_more_overrides(more)
        }
    }

    /// Whether a client gave values over the file.
    pub fn has_client_overrides(&self) -> bool {
        self.given_by == GivenBy::Client
    }

    /// An error in the values over the file, naming what gave them. `at` is the
    /// key it is about, if there is one.
    pub fn override_error(&self, at: Option<&str>, message: impl fmt::Display) -> ConfigError {
        let given_by = match self.given_by {
            GivenBy::Flag => "-c",
            GivenBy::Client => "config",
        };
        let at = at.map(|key| format!(" {key}")).unwrap_or_default();
        ConfigError::Override(format!("{given_by}{at}: {message}"))
    }

    /// This run's `-c` values as one table, a later one over an earlier
    /// one: what [`Loaded::flags`] holds, without reading the file.
    pub fn flags(&self) -> Result<toml::Table, ConfigError> {
        let mut flags = toml::Table::new();
        for o in &self.overrides {
            set_path(&mut flags, &o.key_path, o.value.clone())
                .map_err(|e| self.override_error(None, e))?;
        }
        Ok(flags)
    }

    /// The file `config.toml` in `config_dir`.
    pub fn in_dir(config_dir: &Path) -> Self {
        Self::new(config_dir.join(FILE_NAME))
    }

    /// Where the file is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read the file. A missing file is an empty config.
    pub fn load(&self) -> Result<Loaded, ConfigError> {
        match self.read_text()? {
            Some(text) => self.parse(&text, true),
            None => self.parse("", false),
        }
    }

    /// Apply `edits` in order and save the file, all or nothing. Refused,
    /// with the file unchanged, when `expected_version` is given and the
    /// file has changed since, when the result wouldn't load, or when an
    /// edit adds a key Koda doesn't know. Returns the file as saved.
    pub fn edit(
        &self,
        expected_version: Option<&str>,
        edits: &[Edit],
    ) -> Result<Loaded, ConfigError> {
        let text = self.read_text()?;
        let before = self.parse(text.as_deref().unwrap_or(""), text.is_some())?;
        if let Some(expected) = expected_version
            && expected != before.version
        {
            return Err(ConfigError::VersionConflict {
                expected: expected.to_string(),
                actual: before.version,
            });
        }
        let mut doc: DocumentMut = text
            .as_deref()
            .unwrap_or("")
            .parse()
            .map_err(|e: toml_edit::TomlError| self.parse_error(e.to_string()))?;
        for edit in edits {
            apply(&mut doc, edit)?;
        }
        let new_text = doc.to_string();
        let after = self
            .parse(&new_text, true)
            .map_err(|e| ConfigError::Edit(format!("the change would leave {e}")))?;
        if let Some(added) = after
            .unknown_keys
            .iter()
            .find(|key| !before.unknown_keys.contains(key))
        {
            return Err(ConfigError::UnknownKey(added.clone()));
        }
        self.write_atomically(&new_text)?;
        Ok(after)
    }

    fn read_text(&self) -> Result<Option<String>, ConfigError> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(ConfigError::Io {
                path: self.path.clone(),
                error,
            }),
        }
    }

    fn parse_error(&self, message: String) -> ConfigError {
        ConfigError::Parse {
            path: self.path.clone(),
            message,
        }
    }

    fn parse(&self, text: &str, exists: bool) -> Result<Loaded, ConfigError> {
        let values: toml::Table =
            toml::from_str(text).map_err(|e| self.parse_error(e.to_string()))?;
        let mut unknown_keys = Vec::new();
        let deserializer =
            toml::Deserializer::parse(text).map_err(|e| self.parse_error(e.to_string()))?;
        let mut config: ConfigToml = serde_ignored::deserialize(deserializer, |path| {
            unknown_keys.push(path.to_string());
        })
        .map_err(|e| self.parse_error(e.to_string()))?;
        let flags = self.flags()?;
        if !self.overrides.is_empty() {
            // The flags alone first, so a bad one is named as a flag.
            let mut unknown = Vec::new();
            serde_ignored::deserialize(toml::Value::Table(flags.clone()), |path| {
                unknown.push(path.to_string());
            })
            .map(|_: ConfigToml| ())
            .map_err(|e| self.override_error(None, e))?;
            if let Some(key) = unknown.first() {
                let given_by = match self.given_by {
                    GivenBy::Flag => "-c/--config",
                    GivenBy::Client => "config",
                };
                return Err(ConfigError::Override(format!(
                    "unknown configuration field `{key}` in {given_by}"
                )));
            }
            // Each value replaces what is at its key path, tables
            // included, as Codex's `-c` does.
            let mut merged = values.clone();
            for o in &self.overrides {
                set_path(&mut merged, &o.key_path, o.value.clone())
                    .map_err(|e| self.override_error(None, e))?;
            }
            config = toml::Value::Table(merged)
                .try_into()
                .map_err(|e| self.override_error(None, e))?;
        }
        Ok(Loaded {
            config,
            flags,
            version: version_of(&values),
            values,
            unknown_keys,
            exists,
        })
    }

    fn write_atomically(&self, text: &str) -> Result<(), ConfigError> {
        let io = |error| ConfigError::Io {
            path: self.path.clone(),
            error,
        };
        // A link stays, as in Codex: the file may be kept in a folder of
        // dotfiles.
        let target = link_target(&self.path).map_err(io)?;
        let parent = match target.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        std::fs::create_dir_all(parent).map_err(io)?;
        // `NamedTempFile` creates the file owner-only (0600) on Unix, so the
        // renamed file is too, whatever mode the old one had.
        let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(io)?;
        tmp.write_all(text.as_bytes()).map_err(io)?;
        tmp.as_file().sync_all().map_err(io)?;
        tmp.persist(&target).map_err(|e| io(e.error))?;
        Ok(())
    }
}

/// Where `path` leads through links, whether or not a file is there yet; `path`
/// itself when it is no link.
fn link_target(path: &Path) -> std::io::Result<PathBuf> {
    let mut target = path.to_path_buf();
    // As many as Linux follows.
    for _ in 0..40 {
        match std::fs::symlink_metadata(&target) {
            Ok(meta) if meta.is_symlink() => {
                let to = std::fs::read_link(&target)?;
                target = match target.parent() {
                    Some(folder) => folder.join(to),
                    None => to,
                };
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => return Ok(target),
        }
    }
    Err(std::io::Error::other("too many links"))
}

/// `sha256:` of the values as canonical JSON (keys sorted), as Codex's
/// `version_for_toml`.
fn version_of(values: &toml::Table) -> String {
    let canonical = serde_json::to_vec(values).unwrap_or_default();
    let digest = Sha256::digest(&canonical);
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256:{hex}")
}

/// Set `value` at the dotted `key_path` in `table`, making tables on the
/// way.
fn set_path(table: &mut toml::Table, key_path: &str, value: toml::Value) -> Result<(), String> {
    let parts: Vec<&str> = key_path.split('.').collect();
    let (last, parents) = parts.split_last().expect("split never yields nothing");
    let mut table = table;
    for (depth, part) in parents.iter().enumerate() {
        let entry = table
            .entry(part.to_string())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        table = entry
            .as_table_mut()
            .ok_or_else(|| format!("`{}` isn't a table", parents[..=depth].join(".")))?;
    }
    table.insert(last.to_string(), value);
    Ok(())
}

fn push_key_paths(table: &toml::Table, prefix: &str, out: &mut Vec<String>) {
    for (key, value) in table {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            toml::Value::Table(inner) => push_key_paths(inner, &path, out),
            _ => out.push(path),
        }
    }
}

fn split_path(key_path: &str) -> Result<Vec<&str>, ConfigError> {
    let parts: Vec<&str> = key_path.split('.').collect();
    if parts.iter().any(|p| p.is_empty()) {
        return Err(ConfigError::Edit(format!(
            "`{key_path}` isn't a config key path"
        )));
    }
    Ok(parts)
}

fn apply(doc: &mut DocumentMut, edit: &Edit) -> Result<(), ConfigError> {
    let parts = split_path(&edit.key_path)?;
    let (last, parents) = parts.split_last().expect("split never yields nothing");
    // A server's keys in the order `McpServerToml` declares them, `command`
    // first, rather than JSON's alphabetical order.
    let order: &[&str] = if parents == [SERVERS_KEY] {
        &SERVER_KEY_ORDER
    } else {
        &[]
    };
    match to_item(&edit.value, order) {
        Some(item) => {
            let mut table: &mut dyn TableLike = doc.as_table_mut();
            for (depth, part) in parents.iter().enumerate() {
                let entry = table.entry(part).or_insert_with(|| {
                    let mut new = toml_edit::Table::new();
                    // `[model_providers]` holds only `[model_providers.x]`
                    // headers; don't print an empty header for it.
                    new.set_implicit(true);
                    Item::Table(new)
                });
                table = entry.as_table_like_mut().ok_or_else(|| {
                    ConfigError::Edit(format!("`{}` isn't a table", parents[..=depth].join(".")))
                })?;
            }
            replace(table, last, item);
        }
        None => {
            let Some(target) = find(doc.as_table(), &parts) else {
                return Ok(());
            };
            let places = places(doc);
            remove(doc.as_table_mut(), &target);
            // From the last one up, so that comments that end up above the
            // same place keep their order.
            for (at, place) in places.iter().enumerate().rev() {
                let Some(kept) = place.comment_to_keep(&target) else {
                    continue;
                };
                if exists(doc.as_table(), &place.path) {
                    continue;
                }
                let next = places[at..]
                    .iter()
                    .find(|next| next.stays_put && exists(doc.as_table(), &next.path));
                put_above(doc, next, kept);
            }
        }
    }
    Ok(())
}

/// Something in the file that a comment can stand above: a `[header]`, a
/// `[[header]]` (its first entry), or a value's key. Not what is under a
/// `[[header]]`.
struct Place {
    path: Vec<String>,
    is_header: bool,
    /// How many of `path`'s keys name the table that holds it: the one whose
    /// header or braces it is under. The rest is its key, dotted or not.
    holder: usize,
    /// Whether its table, the one it heads or the one that holds it, was read
    /// from the file. One that an earlier edit of the same batch made is
    /// printed after whichever table is before it, so a removal can move it.
    stays_put: bool,
    /// The text between it and what is before it.
    above: String,
}

impl Place {
    /// The part of the comment above it that stays in the file when the
    /// removal of `target` takes it away: the lines up to the last blank one.
    /// A comment directly above goes with it, and so do those on the settings
    /// inside a removed section.
    fn comment_to_keep(&self, target: &[String]) -> Option<&str> {
        if !self.is_header && self.holder >= target.len() {
            return None;
        }
        up_to_last_blank_line(&self.above).filter(|kept| !kept.trim().is_empty())
    }
}

/// Every [`Place`], in the order the file is printed in.
fn places(doc: &DocumentMut) -> Vec<Place> {
    let mut tables = Vec::new();
    push_tables(doc.as_table(), &mut Vec::new(), &mut tables);
    tables.sort_by_key(|(position, path, _, _)| (!path.is_empty(), *position));
    let mut places = Vec::new();
    for (_, path, table, is_array) in tables {
        let stays_put = path.is_empty() || table.position().is_some();
        let values = if is_array {
            Vec::new()
        } else {
            table.get_values()
        };
        // As `toml_edit` prints it: only a header written in the file shows.
        if !path.is_empty() && (is_array || !(table.is_implicit() && values.is_empty())) {
            places.push(Place {
                path: path.clone(),
                is_header: true,
                holder: path.len() - 1,
                stays_put,
                above: prefix(table.decor()),
            });
        }
        push_values(values, &path, stays_put, &mut places);
    }
    places
}

/// `table` and the ones inside it that have their own header (including the
/// first entry of a `[[section]]`), each with its position and whether it is
/// an array-of-tables entry. One made by an edit has none, and is printed
/// after the one before.
fn push_tables<'a>(
    table: &'a toml_edit::Table,
    path: &mut Vec<String>,
    out: &mut Vec<(isize, Vec<String>, &'a toml_edit::Table, bool)>,
) {
    if !table.is_dotted() {
        let before = out.last().map_or(0, |(position, ..)| *position);
        out.push((
            table.position().unwrap_or(before),
            path.clone(),
            table,
            false,
        ));
    }
    for (key, item) in table.iter() {
        match item {
            Item::Table(inner) => {
                path.push(key.to_string());
                push_tables(inner, path, out);
                path.pop();
            }
            Item::ArrayOfTables(array) => {
                if let Some(first) = array.get(0) {
                    path.push(key.to_string());
                    let before = out.last().map_or(0, |(position, ..)| *position);
                    out.push((
                        first.position().unwrap_or(before),
                        path.clone(),
                        first,
                        true,
                    ));
                    path.pop();
                }
            }
            _ => {}
        }
    }
}

/// The values of the table at `holder`, and those in inline tables among them.
fn push_values(
    values: Vec<(Vec<&toml_edit::Key>, &toml_edit::Value)>,
    holder: &[String],
    stays_put: bool,
    out: &mut Vec<Place>,
) {
    for (keys, value) in values {
        let Some(key) = keys.last() else { continue };
        let path: Vec<String> = holder
            .iter()
            .cloned()
            .chain(keys.iter().map(|key| key.get().to_string()))
            .collect();
        out.push(Place {
            path: path.clone(),
            is_header: false,
            holder: holder.len(),
            stays_put,
            above: prefix(key.leaf_decor()),
        });
        if let Some(inline) = value.as_inline_table() {
            push_values(inline.get_values(), &path, stays_put, out);
        }
    }
}

/// The text in front of a key or a header.
fn prefix(decor: &toml_edit::Decor) -> String {
    decor
        .prefix()
        .and_then(|prefix| prefix.as_str())
        .unwrap_or("")
        .to_string()
}

/// The lines of `prefix` up to its last blank line: the part of the text above
/// a key or table that is not directly about it. What follows the last line
/// break is the key's or the header's own indentation, not a blank line.
fn up_to_last_blank_line(prefix: &str) -> Option<&str> {
    let mut end = None;
    let mut offset = 0;
    for line in prefix.split_inclusive('\n') {
        offset += line.len();
        if line.ends_with('\n') && line.trim().is_empty() {
            end = Some(offset);
        }
    }
    prefix.get(..end?)
}

/// Whether something is at `path`.
fn exists(table: &dyn TableLike, path: &[String]) -> bool {
    match path.split_first() {
        None => true,
        Some((first, rest)) => table.get(first).is_some_and(|item| {
            rest.is_empty()
                || item
                    .as_table_like()
                    .is_some_and(|inner| exists(inner, rest))
        }),
    }
}

/// Put `kept` above `next`, or at the end of the file if there is none.
fn put_above(doc: &mut DocumentMut, next: Option<&Place>, kept: &str) {
    let above = |decor: &mut toml_edit::Decor| {
        let existing = prefix(decor);
        let existing = existing.trim_start_matches(['\n', '\r']);
        decor.set_prefix(format!("{kept}{existing}"));
    };
    match next {
        Some(next) if next.is_header => {
            if let Some(decor) = header_decor_mut(doc, &next.path) {
                above(decor);
            }
        }
        Some(next) => {
            let Some((leaf, parents)) = next.path.split_last() else {
                return;
            };
            let mut table: &mut dyn TableLike = doc.as_table_mut();
            for part in parents {
                let Some(inner) = table.get_mut(part).and_then(Item::as_table_like_mut) else {
                    return;
                };
                table = inner;
            }
            if let Some(mut key) = table.key_mut(leaf) {
                above(key.leaf_decor_mut());
            }
        }
        None => {
            let rest = doc.trailing().as_str().unwrap_or("").to_string();
            doc.set_trailing(format!("{kept}{rest}"));
        }
    }
}

fn header_decor_mut<'a>(
    doc: &'a mut DocumentMut,
    path: &[String],
) -> Option<&'a mut toml_edit::Decor> {
    let (last, parents) = path.split_last()?;
    let mut table: &mut dyn TableLike = doc.as_table_mut();
    for part in parents {
        table = table.get_mut(part)?.as_table_like_mut()?;
    }
    match table.get_mut(last)? {
        Item::Table(table) => Some(table.decor_mut()),
        Item::ArrayOfTables(array) => Some(array.get_mut(0)?.decor_mut()),
        _ => None,
    }
}

/// Set `key` to `item`, keeping what a person wrote around the old one: a
/// value's comments, and a table's header comments and place in the file.
fn replace(table: &mut dyn TableLike, key: &str, mut item: Item) {
    match (table.get_mut(key), &mut item) {
        (Some(Item::Value(old)), Item::Value(new)) => {
            *new.decor_mut() = old.decor().clone();
            *old = new.clone();
        }
        (Some(Item::Table(old)), Item::Table(new)) => {
            *new.decor_mut() = old.decor().clone();
            if let Some(position) = old.position() {
                new.set_position(Some(position));
            }
            *old = new.clone();
        }
        _ => {
            table.insert(key, item);
        }
    }
}

/// The keys that lead to what is at `parts`. A key with dots in it is found
/// too: a key path can't quote one.
fn find(table: &dyn TableLike, parts: &[&str]) -> Option<Vec<String>> {
    (1..=parts.len()).find_map(|end| {
        let (key, rest) = parts.split_at(end);
        let key = key.join(".");
        let item = table.get(&key)?;
        let mut path = match rest {
            [] => Vec::new(),
            _ => find(item.as_table_like()?, rest)?,
        };
        path.insert(0, key);
        Some(path)
    })
}

/// Remove what is at `path`, then any parent table the removal left empty, so
/// no bare `[model_providers.x]` header is left behind.
fn remove(table: &mut dyn TableLike, path: &[String]) {
    let Some((key, rest)) = path.split_first() else {
        return;
    };
    if !rest.is_empty() {
        let Some(inner) = table.get_mut(key).and_then(Item::as_table_like_mut) else {
            return;
        };
        remove(inner, rest);
        if !inner.is_empty() {
            return;
        }
    }
    table.remove(key);
}

/// The key that holds MCP servers: `[mcp_servers.<name>]`.
pub(crate) const SERVERS_KEY: &str = "mcp_servers";

/// [`McpServerToml`]'s fields in declaration order.
const SERVER_KEY_ORDER: [&str; 16] = [
    "command",
    "args",
    "env",
    "env_vars",
    "cwd",
    "url",
    "bearer_token_env_var",
    "http_headers",
    "startup_timeout_sec",
    "tool_timeout_sec",
    "required",
    "enabled_tools",
    "disabled_tools",
    "tool_input_schema_max_bytes",
    "omit_tools_from",
    "scopes",
];

/// A JSON value as TOML: `None` for `null`. An object becomes a table, its
/// keys in `order` first, then the rest; objects inside it become inline
/// tables.
fn to_item(value: &JsonValue, order: &[&str]) -> Option<Item> {
    match value {
        JsonValue::Object(map) => {
            let rank = |key: &str| order.iter().position(|k| *k == key).unwrap_or(order.len());
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by_key(|(key, _)| rank(key));
            let mut table = toml_edit::Table::new();
            for (key, value) in entries {
                if let Some(value) = to_value(value) {
                    table.insert(key, Item::Value(value));
                }
            }
            Some(Item::Table(table))
        }
        other => to_value(other).map(Item::Value),
    }
}

fn to_value(value: &JsonValue) -> Option<toml_edit::Value> {
    Some(match value {
        JsonValue::Null => return None,
        JsonValue::Bool(b) => (*b).into(),
        JsonValue::Number(n) => match n.as_i64() {
            Some(i) => i.into(),
            None => n.as_f64()?.into(),
        },
        JsonValue::String(s) => s.as_str().into(),
        JsonValue::Array(items) => {
            let mut array = toml_edit::Array::new();
            for item in items.iter().filter_map(to_value) {
                array.push(item);
            }
            array.into()
        }
        JsonValue::Object(map) => {
            let mut inline = toml_edit::InlineTable::new();
            for (key, value) in map {
                if let Some(value) = to_value(value) {
                    inline.insert(key, value);
                }
            }
            inline.into()
        }
    })
}

/// The smallest `turn_token_budget`: the Claude API refuses a task budget
/// under 20,000 tokens, and one that small stops a turn before it starts.
pub const MIN_TURN_TOKEN_BUDGET: u64 = 20_000;

/// Read `turn_token_budget`, refusing one under [`MIN_TURN_TOKEN_BUDGET`].
fn turn_token_budget<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let tokens = u64::deserialize(deserializer)?;
    if tokens < MIN_TURN_TOKEN_BUDGET {
        return Err(serde::de::Error::custom(format!(
            "turn_token_budget is {tokens}; it must be at least {MIN_TURN_TOKEN_BUDGET} tokens"
        )));
    }
    Ok(Some(tokens))
}

#[cfg(test)]
mod tests;
