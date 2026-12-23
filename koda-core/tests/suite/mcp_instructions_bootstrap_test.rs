//! MCP server `instructions` must reach the model in the production path
//! (#922): once, in the system prompt's `# MCP Server Instructions`
//! section, as Claude Code puts them, and not in the tools' descriptions.
//!
//! The tools are read per turn from the live `McpManager`, so a server that
//! connects after the agent is built still reaches the next turn (the bug
//! #927 shipped), and a turn waits for a busy manager, as Codex waits for its
//! tool list, rather than dropping the MCP tools for that turn.
//!
//! Each server is a real MCP server over stdio, a small `sh` script, so
//! the instructions arrive through `initialize` as they do in use.
//!
//! Run with: `cargo nextest run -p koda-core -E 'test(/^suite::mcp_instructions_bootstrap_test::/)'`

use koda_core::providers::ToolDefinition;
use koda_core::{
    engine::EngineCommand,
    mcp::{
        McpManager,
        config::{McpServerConfig, McpTransport},
    },
    session::{KodaSession, SessionCancel},
    tools::ToolRegistry,
    trust::TrustMode,
};
use koda_test_utils::{ChatMessage, Env, MockProvider, MockResponse, TestSink};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::{RwLock, mpsc};

/// An MCP server over stdio that answers `initialize` with `instructions`
/// (none when `None`) and lists one tool, `lookup`.
fn stdio_server(instructions: Option<&str>) -> McpServerConfig {
    const SERVER: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      if [ -n "$INSTRUCTIONS" ]; then extra=",\"instructions\":\"$INSTRUCTIONS\""; else extra=""; fi
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"test","version":"0.1.0"}%s}}\n' "$id" "$extra" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"lookup","description":"Look something up.","inputSchema":{"type":"object","properties":{}}}]}}\n' "$id" ;;
  esac
done
"#;
    let mut env = HashMap::new();
    if let Some(text) = instructions {
        env.insert("INSTRUCTIONS".to_string(), text.to_string());
    }
    McpServerConfig {
        transport: McpTransport::Stdio {
            command: "sh".into(),
            args: vec!["-c".into(), SERVER.into()],
            env,
            env_vars: Vec::new(),
            cwd: None,
        },
        startup_timeout_sec: 10,
        tool_timeout_sec: 10,
        enabled_tools: None,
        disabled_tools: None,
        required: false,
        tool_input_schema_max_bytes: None,
        omit_tools_from: None,
        scopes: None,
    }
}

/// What the provider was sent on each call: the messages and the tools.
type Recorded = (
    Arc<Mutex<Vec<Vec<ChatMessage>>>>,
    Arc<Mutex<Vec<Vec<ToolDefinition>>>>,
);

/// Build a `KodaSession` with `mcp_manager` attached, and handles to what
/// the provider is sent.
async fn make_session_with_mcp(
    env: &Env,
    responses: Vec<MockResponse>,
    mcp_manager: McpManager,
) -> (KodaSession, SessionCancel, Recorded) {
    let cancel = SessionCancel::new();
    let tools = ToolRegistry::new(env.root.clone(), env.config.max_context_tokens);
    tools.set_mcp_manager(Arc::new(RwLock::new(mcp_manager)));

    let agent = Arc::new(koda_core::agent::KodaAgent {
        project_root: env.root.clone(),
        tools,
        tool_defs: koda_core::tools::ToolCatalog::new().get_definitions(&[], &[]),
        system_prompt: "You are a test assistant.".to_string(),
        prompt_model: String::new(),
        semantic_memory: Default::default(),
        interactive: false,
    });
    agent
        .tools
        .set_session(Arc::new(env.db.clone()), env.session_id.clone());

    let provider = MockProvider::new(responses);
    let recorded = (
        provider.recorded_calls_handle(),
        provider.recorded_tools_handle(),
    );
    let session = KodaSession {
        id: env.session_id.clone(),
        agent,
        db: env.db.clone(),
        provider: Box::new(provider),
        mode: koda_core::trust::new_shared_trust(TrustMode::Auto),
        cancel: cancel.clone(),
        title_set: false,
        proxy: None,
        socks5_proxy: None,
        bg_agents: koda_core::child_agent::new_shared(),
        git_snapshot: Default::default(),
        sub_agent_cache: koda_core::sub_agent_cache::SubAgentCache::new(),
        session_allows: Default::default(),
        event_forwarder: None,
        queued_steers: Vec::new(),
        suggestion: Default::default(),
        keeps_suggestion_request: false,
        output_schema: None,
        sent_folder_instructions: Default::default(),
    };
    (session, cancel, recorded)
}

async fn run_one_turn(env: &Env, session: &mut KodaSession) {
    let sink = TestSink::new();
    let (_, mut cmd_rx) = mpsc::channel::<EngineCommand>(1);
    session
        .run_turn(&env.config, None, &sink, &mut cmd_rx, None)
        .await
        .expect("turn should succeed");
}

/// The system prompt of the last call.
fn last_system_prompt(recorded: &Recorded) -> String {
    let calls = recorded.0.lock().unwrap().clone();
    let call = calls.last().expect("the provider was called");
    call.iter()
        .find(|m| m.role == "system")
        .and_then(|m| m.content.clone())
        .unwrap_or_default()
}

/// The description of `name` in the last call's tools, if offered.
fn last_description(recorded: &Recorded, name: &str) -> Option<String> {
    let tools = recorded.1.lock().unwrap().clone();
    tools
        .last()
        .expect("the provider was called")
        .iter()
        .find(|d| d.name == name)
        .map(|d| d.description.clone())
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn instructions_are_in_the_system_prompt_once() {
    let env = Env::new().await;
    env.insert_user_message("hello").await;
    let mut manager = McpManager::new();
    manager
        .add_server(
            "playwright".into(),
            stdio_server(Some("Prefer locator-based queries over CSS selectors.")),
        )
        .await
        .expect("the server connects");
    let (mut session, _cancel, recorded) =
        make_session_with_mcp(&env, vec![MockResponse::Text("ok".into())], manager).await;

    run_one_turn(&env, &mut session).await;

    let description =
        last_description(&recorded, "playwright__lookup").expect("the MCP tool is offered");
    assert!(
        description.ends_with("] Look something up."),
        "{description}"
    );
    let prompt = last_system_prompt(&recorded);
    assert!(
        prompt.contains(
            "# MCP Server Instructions\n\nThe following MCP servers have provided instructions \
             for how to use their tools and resources:\n\n## playwright\n\
             Prefer locator-based queries over CSS selectors.\n"
        ),
        "{prompt}"
    );
    assert_eq!(
        prompt.matches("Prefer locator-based").count(),
        1,
        "{prompt}"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_without_instructions_adds_no_section() {
    let env = Env::new().await;
    env.insert_user_message("hello").await;
    let mut manager = McpManager::new();
    manager
        .add_server("silent".into(), stdio_server(None))
        .await
        .expect("the server connects");
    let (mut session, _cancel, recorded) =
        make_session_with_mcp(&env, vec![MockResponse::Text("ok".into())], manager).await;

    run_one_turn(&env, &mut session).await;

    let description = last_description(&recorded, "silent__lookup").expect("offered");
    assert!(
        description.ends_with("] Look something up."),
        "{description}"
    );
    let prompt = last_system_prompt(&recorded);
    assert!(!prompt.contains("# MCP Server Instructions"), "{prompt}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_servers_means_no_mcp_tools() {
    let env = Env::new().await;
    env.insert_user_message("hello").await;
    let (mut session, _cancel, recorded) = make_session_with_mcp(
        &env,
        vec![MockResponse::Text("ok".into())],
        McpManager::new(),
    )
    .await;

    run_one_turn(&env, &mut session).await;

    let tools = recorded.1.lock().unwrap().clone();
    assert!(
        !tools[0].iter().any(|d| d.name.contains("__")),
        "no MCP tools without a server"
    );
}

/// A server that connects after the agent is built, as `/mcp add` does,
/// reaches the next turn (#922).
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_connected_mid_session_reaches_the_next_turn() {
    let env = Env::new().await;
    env.insert_user_message("hello").await;
    let (mut session, _cancel, recorded) = make_session_with_mcp(
        &env,
        vec![
            MockResponse::Text("first".into()),
            MockResponse::Text("second".into()),
        ],
        McpManager::new(),
    )
    .await;
    run_one_turn(&env, &mut session).await;
    assert_eq!(last_description(&recorded, "late__lookup"), None);
    assert!(!last_system_prompt(&recorded).contains("Late-connecting"));

    {
        let mgr = session.agent.tools.mcp_manager().expect("manager attached");
        let mut guard = mgr.write().await;
        guard
            .add_server(
                "late".into(),
                stdio_server(Some("Late-connecting guidance.")),
            )
            .await
            .expect("the server connects");
    }
    env.insert_user_message("anything new?").await;
    run_one_turn(&env, &mut session).await;

    assert!(
        last_description(&recorded, "late__lookup").is_some(),
        "offered"
    );
    let prompt = last_system_prompt(&recorded);
    assert!(
        prompt.contains("## late\nLate-connecting guidance.\n"),
        "{prompt}"
    );
}

/// A turn that starts while the manager is busy still offers the MCP tools:
/// it waits for the manager, as Codex waits for its tool list. (The turn
/// already waited at its start for servers still connecting; this guards
/// that no later read skips a busy manager.)
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_manager_is_waited_for_not_skipped() {
    let env = Env::new().await;
    env.insert_user_message("hello").await;
    let mut manager = McpManager::new();
    manager
        .add_server("mail".into(), stdio_server(Some("Be polite.")))
        .await
        .expect("the server connects");
    let (mut session, _cancel, recorded) =
        make_session_with_mcp(&env, vec![MockResponse::Text("ok".into())], manager).await;
    let mgr = session.agent.tools.mcp_manager().expect("manager attached");
    let busy = mgr.clone().write_owned().await;
    let release = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        drop(busy);
    });

    run_one_turn(&env, &mut session).await;
    release.await.unwrap();

    assert!(
        last_description(&recorded, "mail__lookup").is_some(),
        "the MCP tool is offered though the manager was busy at the start"
    );
    let prompt = last_system_prompt(&recorded);
    assert!(prompt.contains("## mail\nBe polite.\n"), "{prompt}");
}
