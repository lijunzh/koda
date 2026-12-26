//! Shared test environment for E2E tests.
//!
//! Provides [`Env`] — an isolated test environment with temp dir, DB,
//! session, config, and tool registry.

use crate::{MockProvider, TestSink};
use koda_core::{
    child_agent::ChildAgentRegistry,
    config::{KodaConfig, ProviderType},
    engine::{EngineCommand, EngineEvent},
    inference::{self, InferenceContext},
    providers::LlmProvider,
    tools::ToolRegistry,
    trust::TrustMode,
};
use koda_state::db::{Database, Role};
use koda_state::session_store::SessionStore;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Mutex to serialize tests that share process-global env vars
/// (`runtime_env` values).  `#[tokio::test(flavor = "multi_thread", worker_threads = 2)]` runs tests concurrently
/// within the same process, so unsynchronized set_var/remove_var
/// on the same env var is a data race.
pub static ENV_MUTEX: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// An isolated test environment with temp dir, DB, session, config,
/// and tool registry.
pub struct Env {
    /// The temporary directory backing this environment.
    /// Kept alive for the lifetime of `Env`.
    pub _tmp: tempfile::TempDir,
    /// Koda's folder for this test ([`KodaConfig::koda_home`]), empty and
    /// apart from the project: the instruction file, notes, skills and
    /// agents come from here, never the developer's real one.
    pub koda_home: PathBuf,
    _home: tempfile::TempDir,
    /// Path to the project root (inside `_tmp`).
    pub root: PathBuf,
    /// SQLite database for this test.
    pub db: Database,
    /// The test session ID.
    pub session_id: String,
    /// Koda configuration for this test.
    pub config: KodaConfig,
    /// Tool registry scoped to the test root.
    pub tools: ToolRegistry,
    /// Trust mode used by the inference loop (default: `Auto`).
    pub trust: TrustMode,
    /// Background agent registry shared across inference calls.
    ///
    /// Tests that spawn background sub-agents can poll this for
    /// live status snapshots, or call [`ChildAgentRegistry::subscribe`]
    /// to get a watch receiver for a specific task.
    pub bg_agents: Arc<ChildAgentRegistry>,
    /// Tools the inference loop marks as found through tool search
    /// ([`koda_core::inference::InferenceContext::deferred_tools`]); none by
    /// default.
    pub deferred_tools: Vec<String>,
    /// The JSON Schema the last reply must match; none by default.
    pub output_schema: Option<serde_json::Value>,
}

/// Builder for [`Env`] — customise provider, context window, agent name, etc.
///
/// ```rust,ignore
/// let env = Env::builder()
///     .max_context_tokens(100_000)
///     .provider_type(ProviderType::LMStudio)
///     .build()
///     .await;
/// ```
pub struct EnvBuilder {
    provider_type: ProviderType,
    agent_name: String,
    max_context_tokens: Option<usize>,
    trust: TrustMode,
}

impl Default for EnvBuilder {
    fn default() -> Self {
        Self {
            provider_type: ProviderType::LMStudio,
            agent_name: "test-agent".into(),
            max_context_tokens: None,
            trust: TrustMode::Auto,
        }
    }
}

impl EnvBuilder {
    /// Override the provider type (default: `LMStudio`).
    pub fn provider_type(mut self, p: ProviderType) -> Self {
        self.provider_type = p;
        self
    }

    /// Override the agent name stored in the session (default: `"test-agent"`).
    pub fn agent_name(mut self, name: impl Into<String>) -> Self {
        self.agent_name = name.into();
        self
    }

    /// Override `max_context_tokens` on the config (default: provider default).
    pub fn max_context_tokens(mut self, n: usize) -> Self {
        self.max_context_tokens = Some(n);
        self
    }

    /// Override the trust mode used by the inference loop (default: `Auto`).
    /// Sets both the inference-loop `mode` and the config trust so
    /// sub-agent clamping observes the correct parent value.
    pub fn trust(mut self, trust: TrustMode) -> Self {
        self.trust = trust;
        self
    }

    /// Build the environment.  Creates a temp dir, DB, session, and tool registry.
    pub async fn build(self) -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let db = Database::init(&root).await.unwrap();
        let session_id = db.create_session(&self.agent_name, &root).await.unwrap();
        let home = tempfile::tempdir().unwrap();
        let koda_home = home.path().to_path_buf();
        let mut config = KodaConfig::default_for_testing(self.provider_type);
        config.koda_home = Some(koda_home.clone());
        config.trust = self.trust;
        if let Some(n) = self.max_context_tokens {
            config.max_context_tokens = n;
            config.model_settings.max_context_tokens = n;
        }
        let tools = ToolRegistry::with_trust_in(
            root.clone(),
            config.max_context_tokens,
            self.trust,
            config.koda_home.clone(),
        );

        let bg_agents = koda_core::child_agent::new_shared();

        Env {
            _tmp: tmp,
            koda_home,
            _home: home,
            root,
            db,
            session_id,
            config,
            tools,
            trust: self.trust,
            bg_agents,
            deferred_tools: Vec::new(),
            output_schema: None,
        }
    }
}

impl Env {
    /// Create a fresh, isolated test environment with defaults.
    pub async fn new() -> Self {
        Self::builder().build().await
    }

    /// Start building a customised environment.
    pub fn builder() -> EnvBuilder {
        EnvBuilder::default()
    }

    /// The tools a turn offers the model, under the config's allow and deny
    /// lists as an agent's are (both empty by default: every tool).
    pub fn tool_defs(&self) -> Vec<koda_core::providers::ToolDefinition> {
        self.tools
            .get_definitions(&self.config.allowed_tools, &self.config.disallowed_tools)
    }

    /// Insert a user message into the test session.
    pub async fn insert_user_message(&self, text: &str) {
        self.insert_message(&Role::User, text).await;
    }

    /// Insert a message with any role into the test session.
    /// Assistant messages are immediately marked complete — they represent
    /// finished turns, not in-progress streams. Tests that want to simulate
    /// an interrupted turn should call `db.insert_message` directly and
    /// omit `mark_message_complete`.
    pub async fn insert_message(&self, role: &Role, text: &str) {
        let mid = self
            .db
            .insert_message(&self.session_id, role, Some(text), None, None, None)
            .await
            .unwrap();
        if *role == Role::Assistant {
            self.db.mark_message_complete(mid).await.unwrap();
        }
    }

    /// Run inference with a MockProvider (convenience wrapper, asserts success).
    pub async fn run_inference(&self, provider: &MockProvider) -> Vec<EngineEvent> {
        self.run_inference_dyn(provider).await
    }

    /// Run inference with any LlmProvider, asserts success.
    pub async fn run_inference_dyn(&self, provider: &dyn LlmProvider) -> Vec<EngineEvent> {
        let (result, events) = self.run_inference_result(provider).await;
        assert!(result.is_ok(), "inference_loop failed: {:?}", result.err());
        events
    }

    /// Run inference and return Result + events (for testing error paths).
    pub async fn run_inference_result(
        &self,
        provider: &dyn LlmProvider,
    ) -> (anyhow::Result<()>, Vec<EngineEvent>) {
        self.run_inference_full(provider, CancellationToken::new())
            .await
    }

    /// Run inference with a cancellation token.
    pub async fn run_inference_cancellable(
        &self,
        provider: &dyn LlmProvider,
        cancel: CancellationToken,
    ) -> (anyhow::Result<()>, Vec<EngineEvent>) {
        self.run_inference_full(provider, cancel).await
    }

    /// Run inference and cancel as soon as an event matching `pred` is
    /// emitted by the engine.
    ///
    /// **#1109 F3**: replaces `tokio::spawn(async { sleep(N).await; cancel(); })`
    /// patterns. Cancellation fires the moment the synchronization
    /// point of interest (e.g. `ToolCallStart`) is observed, making
    /// the test deterministic regardless of CI runner speed.
    pub async fn run_inference_cancel_on_event<F>(
        &self,
        provider: &dyn LlmProvider,
        pred: F,
    ) -> (anyhow::Result<()>, Vec<EngineEvent>)
    where
        F: Fn(&EngineEvent) -> bool + Send + Sync + 'static,
    {
        let cancel = CancellationToken::new();
        // Cancelled inside the sink's `emit`, as the event happens: a task
        // watching the events would cancel later, and a short wait after
        // the event (a stream retry's 1 s) could run out first.
        let sink = Arc::new(TestSink::new());
        sink.cancel_when(cancel.clone(), pred);
        self.run_inference_with_sink(provider, cancel, sink).await
    }

    /// Full inference run with all knobs exposed.
    async fn run_inference_full(
        &self,
        provider: &dyn LlmProvider,
        cancel: CancellationToken,
    ) -> (anyhow::Result<()>, Vec<EngineEvent>) {
        self.run_inference_with_sink(provider, cancel, Arc::new(TestSink::new()))
            .await
    }

    /// Same as `run_inference_full` but lets the caller supply the
    /// sink — used by `run_inference_cancel_on_event` which needs to
    /// subscribe to the live event stream before inference begins.
    ///
    /// **Public so tests for asynchronously-spawned work (e.g.
    /// background sub-agents) can subscribe to the sink BEFORE
    /// inference starts and keep reading after it returns** — events
    /// emitted by tokio::spawn'd tasks may arrive after the parent's
    /// inference_loop completes, so the static `events()` snapshot at
    /// return time is not canonical for those tests. See the QA-001
    /// regression in `e2e_agent_test.rs` for the worked example.
    pub async fn run_inference_with_sink(
        &self,
        provider: &dyn LlmProvider,
        cancel: CancellationToken,
        sink: Arc<TestSink>,
    ) -> (anyhow::Result<()>, Vec<EngineEvent>) {
        let (_, mut cmd_rx) = mpsc::channel::<EngineCommand>(1);
        let tool_defs = self.tool_defs();
        // #1022 B12: registry lives on the session in production.
        // Env now holds one shared registry per test so background
        // agents spawned during inference remain visible after
        // run_inference returns (enables QA-001 iteration-counter test).
        let bg_agents = Arc::clone(&self.bg_agents);
        let sub_agent_cache = koda_core::sub_agent_cache::SubAgentCache::new();
        // The turn's meter and its token budget, as a session's turn has.
        let meter =
            koda_core::engine::TurnMeter::with_budget(sink.as_ref(), self.config.turn_token_budget);

        let result = inference::inference_loop(InferenceContext {
            project_root: &self.root,
            config: &self.config,
            db: &self.db,
            session_id: &self.session_id,
            system_prompt: "You are a test assistant.",
            memory_context: None,
            context_notes: None,
            git_snapshot: &koda_core::git::GitSnapshot::default(),
            provider,
            tools: &self.tools,
            tool_defs: &tool_defs,
            deferred_tools: &self.deferred_tools,
            prompt_parts: None,
            pending_images: None,
            mode: self.trust,
            follows: None,
            sink: &meter,
            cancel,
            cmd_rx: &mut cmd_rx,
            queued_steers: &mut Vec::new(),
            sent_folder_instructions: &Default::default(),
            bg_agents: &bg_agents,
            sub_agent_cache: &sub_agent_cache,
            output_schema: self.output_schema.as_ref(),
            caller_spawner: None,
            suggestion: None,
            session_allows: &koda_core::trust::SessionAllows::default(),
            // #1325 Phase 4: test envs are always the user-facing
            // root agent. SpawnAgent-driven children get their own
            // path injected by the spawn machinery and don't reach
            // here.
        })
        .await;

        (result, sink.events())
    }
}
