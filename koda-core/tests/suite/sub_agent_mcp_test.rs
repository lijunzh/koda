//! A sub-agent has the thread's MCP servers, as Codex's and Claude Code's
//! sub-agents do: their tools are offered to it, with the servers'
//! instructions in its system prompt, as a turn's are.

use koda_core::mcp::McpManager;
use koda_core::mcp::config::{McpServerConfig, McpTransport};
use koda_core::trust::TrustMode;
use koda_test_utils::network::FakeLlmServer;
use koda_test_utils::{ENV_MUTEX, Env, MockProvider, MockResponse};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// An MCP server over stdio with instructions and one tool, `lookup`.
fn stdio_server() -> McpServerConfig {
    const SERVER: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"test","version":"0.1.0"},"instructions":"Look things up politely."}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"lookup","description":"Look something up.","inputSchema":{"type":"object","properties":{}}}]}}\n' "$id" ;;
  esac
done
"#;
    McpServerConfig {
        transport: McpTransport::Stdio {
            command: "sh".into(),
            args: vec!["-c".into(), SERVER.into()],
            env: HashMap::new(),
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

/// [`stdio_server`] with no tools.
fn server_without_tools() -> McpServerConfig {
    let mut config = stdio_server();
    let McpTransport::Stdio { args, .. } = &mut config.transport else {
        unreachable!("it runs over stdio");
    };
    let tool = r#"{"name":"lookup","description":"Look something up.","inputSchema":{"type":"object","properties":{}}}"#;
    assert!(args[1].contains(tool));
    args[1] = args[1].replace(tool, "");
    config
}

/// What an MCP tool shows reaches the model as an image, and its text beside it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_mcp_tools_image_reaches_the_model() {
    let _lock = ENV_MUTEX.lock().await;
    let env = Env::builder().trust(TrustMode::Auto).build().await;
    // One pixel, under a type no provider takes.
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let mut config = stdio_server();
    let McpTransport::Stdio { args, .. } = &mut config.transport else {
        unreachable!("it runs over stdio");
    };
    let answer = format!(
        r#"  case "$line" in
    *'"method":"tools/call"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"content":[{{"type":"text","text":"The page."}},{{"type":"image","mimeType":"image/x-png","data":"{PNG}"}}]}}}}\n' "$id" ;;"#
    );
    args[1] = args[1].replace("  case \"$line\" in", &answer);
    let mut manager = McpManager::new();
    manager
        .add_server("docs".into(), config)
        .await
        .expect("the server connects");
    env.tools.set_mcp_manager(Arc::new(RwLock::new(manager)));
    let result = env.tools.execute("docs__lookup", "{}", None, None).await;
    assert!(
        result.success && result.output.contains("The page."),
        "{}",
        result.output
    );
    let images: Vec<(&str, &str)> = result
        .images
        .iter()
        .map(|image| (image.media_type.as_str(), image.base64.as_str()))
        .collect();
    assert_eq!(images, [("image/png", PNG)]);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agent_is_offered_the_threads_mcp_tools() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::builder().trust(TrustMode::Auto).build().await;
    let server = FakeLlmServer::spawn().await;
    server
        .mount_script_json(&serde_json::json!([{ "text": "Nothing to look up." }]).to_string())
        .await;
    // The sub-agent takes the thread's provider; a project agent file
    // can't name its own.
    env.config.base_url = server.url();
    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    let agent = serde_json::json!({
        "name": "looker",
        "system_prompt": "You look things up.",
        "allowed_tools": [],
        "trust": "auto",
        "model": "stub"
    });
    std::fs::write(agents_dir.join("looker.json"), agent.to_string()).unwrap();
    let mut manager = McpManager::new();
    manager
        .add_server("docs".into(), stdio_server())
        .await
        .expect("the server connects");
    env.tools.set_mcp_manager(Arc::new(RwLock::new(manager)));
    env.insert_user_message("delegate").await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({ "agent_name": "looker", "prompt": "look it up" }),
        ),
        MockResponse::Text("Done.".into()),
    ]);

    let events = env.run_inference(&provider).await;
    let told = events
        .iter()
        .find_map(|e| match e {
            koda_core::engine::EngineEvent::ToolCallResult { name, output, .. }
                if name == "InvokeAgent" =>
            {
                Some(output.clone())
            }
            _ => None,
        })
        .unwrap_or_default();

    let calls: Vec<serde_json::Value> = server
        .received_requests()
        .await
        .iter()
        // Its model calls: an agent on its own model first asks the
        // provider about it, as the main thread does.
        .filter(|r| r.url.path().ends_with("/chat/completions"))
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect();
    assert!(!calls.is_empty(), "the sub-agent made no call: {told}");
    let tools = calls[0]["tools"]
        .as_array()
        .expect("the sub-agent is offered tools");
    let lookup = tools
        .iter()
        .find(|t| t["function"]["name"] == "docs__lookup")
        .unwrap_or_else(|| panic!("no MCP tool among {tools:#?}"));
    let description = lookup["function"]["description"].as_str().unwrap();
    assert!(
        description.ends_with("] Look something up."),
        "{description}"
    );
    let system = calls[0]["messages"][0]["content"]
        .as_str()
        .unwrap_or_default();
    assert!(
        system.contains("# MCP Server Instructions")
            && system.contains("## docs\nLook things up politely.\n"),
        "{system}"
    );
}

/// An agent whose only tools are those of a server that isn't running isn't
/// started, and the model hears of the server, not that the file is wrong: it
/// would go and change that.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_whose_mcp_server_is_down_hears_of_the_server() {
    let _lock = ENV_MUTEX.lock().await;
    for (allowed, fix_the_file) in [
        (vec!["mcp__docs"], false),
        (vec!["docs__lookup", "docs__*"], false),
        (vec!["mcp__docs", "Grpe"], true),
        (vec!["mcp__other"], true),
    ] {
        let env = Env::builder().trust(TrustMode::Auto).build().await;
        let agents_dir = env.root.join(".koda/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        let agent = serde_json::json!({
            "name": "looker",
            "system_prompt": "You look things up.",
            "allowed_tools": allowed,
            "trust": "auto",
            "model": "stub"
        });
        std::fs::write(agents_dir.join("looker.json"), agent.to_string()).unwrap();
        let mut down = stdio_server();
        if let McpTransport::Stdio { command, .. } = &mut down.transport {
            *command = "/nonexistent/docs-server".into();
        }
        let manager = Arc::new(RwLock::new(McpManager::new()));
        McpManager::start_all(&manager, HashMap::from([("docs".into(), down)])).await;
        McpManager::wait_for_startup(&manager, None).await;
        env.tools.set_mcp_manager(manager);
        env.insert_user_message("delegate").await;
        let provider = MockProvider::new(vec![
            MockResponse::tool_call(
                "InvokeAgent",
                serde_json::json!({ "agent_name": "looker", "prompt": "look it up" }),
            ),
            MockResponse::Text("Done.".into()),
        ]);

        let events = env.run_inference(&provider).await;
        let told = events
            .iter()
            .find_map(|e| match e {
                koda_core::engine::EngineEvent::ToolCallResult { name, output, .. }
                    if name == "InvokeAgent" =>
                {
                    Some(output.clone())
                }
                _ => None,
            })
            .unwrap_or_default();
        assert!(told.contains("Agent 'looker' wasn't started"), "{told}");
        assert_eq!(told.contains("Fix allowed_tools"), fix_the_file, "{told}");
        assert_eq!(
            told.contains("MCP server 'docs' isn't connected"),
            allowed[0] != "mcp__other",
            "{told}"
        );
    }
}

/// What a turn and a sub-agent both build their MCP part of a request from:
/// for a Claude model that searches, the tools are found on demand and the
/// system prompt says whose; for any other, they are listed up front. The
/// instructions are in the system prompt either way.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_model_that_searches_finds_the_mcp_tools_on_demand() {
    let mut env = Env::builder().build().await;
    let mut manager = McpManager::new();
    manager
        .add_server("docs".into(), stdio_server())
        .await
        .expect("the server connects");
    let mcp = Arc::new(RwLock::new(manager));

    env.config.provider_type = koda_core::config::ProviderType::Anthropic;
    env.config.model = "claude-sonnet-5-5".into();
    let request = koda_core::tools::catalog::mcp_request(Some(&mcp), &env.config, &[]).await;
    // The server's tools, and the tools that list and read MCP resources:
    // deferred too, so the tools sent up front are the same with a server
    // as without one.
    assert_eq!(
        request.deferred_tools,
        [
            "docs__lookup",
            "ListMcpResources",
            "ListMcpResourceTemplates",
            "ReadMcpResource"
        ]
    );
    assert!(request.searches);
    assert!(
        request.deferred_note.contains("docs"),
        "{}",
        request.deferred_note
    );
    // Deferred, not left out: a call is checked against the request's tools.
    for name in &request.deferred_tools {
        assert!(
            request.tool_defs.iter().any(|d| &d.name == name),
            "{name} isn't in the request"
        );
    }
    assert!(
        request
            .instructions
            .contains("## docs\nLook things up politely.\n")
    );

    env.config.provider_type = koda_core::config::ProviderType::LMStudio;
    env.config.model = "qwen".into();
    let request = koda_core::tools::catalog::mcp_request(Some(&mcp), &env.config, &[]).await;
    assert!(request.deferred_tools.is_empty());
    assert!(!request.searches);
    assert_eq!(request.deferred_note, "");
    assert!(
        request
            .instructions
            .contains("## docs\nLook things up politely.\n")
    );
}

/// The prompt tells an agent about the servers whose tools its lists leave
/// it, and no others: their instructions, and for a model that searches,
/// which servers' tools it can search for. Codex's instructions are part of
/// the server's tools, so they go with them.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_an_agent_has_no_tool_of_isnt_in_its_prompt() {
    let mut env = Env::builder().build().await;
    let mut manager = McpManager::new();
    // `notes` has instructions and no tools, only resources to read.
    for (name, server) in [
        ("docs", stdio_server()),
        ("mail", stdio_server()),
        ("notes", server_without_tools()),
    ] {
        manager
            .add_server(name.into(), server)
            .await
            .expect("the server connects");
    }
    let mcp = Arc::new(RwLock::new(manager));
    type Names = &'static [&'static str];
    const NO_MCP: Names = &[
        "mcp__*",
        "ListMcpResources",
        "ListMcpResourceTemplates",
        "ReadMcpResource",
    ];
    const DOCS_ONLY: Names = &[
        "mcp__mail",
        "ListMcpResources",
        "ListMcpResourceTemplates",
        "ReadMcpResource",
    ];
    // The lists, the servers told of, and whether the resource tools are.
    let cases: [(Names, Names, Names, bool); 8] = [
        (&[], &[], &["docs", "mail"], true),
        (&[], &["mail__lookup"], &["docs"], true),
        (&[], &["mcp__*"], &[], true),
        (&[], NO_MCP, &[], false),
        (&[], DOCS_ONLY, &["docs"], false),
        (&["Read"], &[], &[], false),
        (&["Read", "docs__*"], &[], &["docs"], false),
        (&["docs__lookup", "ReadMcpResource"], &[], &["docs"], true),
    ];
    for (provider, model, searches) in [
        (
            koda_core::config::ProviderType::Anthropic,
            "claude-sonnet-5-5",
            true,
        ),
        (koda_core::config::ProviderType::LMStudio, "qwen", false),
    ] {
        env.config.provider_type = provider;
        env.config.model = model.into();
        for (allowed, denied, servers, resources) in cases {
            let case = format!("{model}, allowed {allowed:?}, denied {denied:?}");
            let names = |list: &[&str]| list.iter().map(|name| name.to_string()).collect();
            env.config.allowed_tools = names(allowed);
            let denied: Vec<String> = names(denied);
            let request =
                koda_core::tools::catalog::mcp_request(Some(&mcp), &env.config, &denied).await;

            let note = &request.deferred_note;
            for server in ["docs", "mail"] {
                let told = servers.contains(&server);
                let heading = format!("## {server}\n");
                assert_eq!(request.instructions.contains(&heading), told, "{case}");
                assert_eq!(note.contains(server), told && searches, "{case}: {note}");
            }
            let of_notes = request.instructions.contains("## notes\n");
            assert_eq!(of_notes, resources, "{case}");
            assert!(!note.contains("notes"), "{case}: {note}");
            assert_eq!(
                request.instructions.is_empty(),
                servers.is_empty() && !resources,
                "{case}"
            );
            let of_resources = note.contains("list and read MCP resources");
            assert_eq!(of_resources, resources && searches, "{case}: {note}");
            assert_eq!(note.is_empty(), request.deferred_tools.is_empty(), "{case}");
            for name in &request.deferred_tools {
                assert!(
                    request.tool_defs.iter().any(|d| &d.name == name),
                    "{case}: {name} is to be searched for and not offered"
                );
            }
        }
    }
}
