//! An agent's `allowed_tools` and `disallowed_tools` hold when a tool is
//! called, not only in the list its model is offered: a model can call a tool
//! it was never shown. Codex answers such a call "unsupported call", and
//! Claude Code "No such tool available".

use koda_core::engine::EngineEvent;
use koda_core::providers::ToolCall;
use koda_test_utils::network::FakeLlmServer;
use koda_test_utils::openai;
use koda_test_utils::{ENV_MUTEX, Env, MockProvider, MockResponse};
use serde_json::{Value, json};

/// A reply that makes these calls.
type Reply = fn(Vec<ToolCall>) -> MockResponse;

/// How a provider hands over a reply's calls: all at once when it ends, or
/// each as it is complete, when a read-only one runs before the reply ends
/// (Anthropic's).
const ROUTES: [(&str, Reply); 2] = [
    ("at the reply's end", MockResponse::ToolCalls),
    ("as it streams", MockResponse::ToolCallsEager),
];

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall {
        id: format!("call_{name}"),
        function_name: name.into(),
        arguments: args.to_string(),
        thought_signature: None,
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| name.to_string()).collect()
}

/// What the call to `name` answered.
fn result_of<'a>(events: &'a [EngineEvent], name: &str) -> &'a str {
    events
        .iter()
        .find_map(|event| match event {
            EngineEvent::ToolCallResult {
                name: called,
                output,
                ..
            } if called == name => Some(output.as_str()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no result for {name}: {events:?}"))
}

fn refusal(name: &str) -> String {
    format!(
        "Error: No such tool available: {name}. {name} is not among the tools available here. \
         Continue with the tools you have."
    )
}

/// The refused calls would each run without asking in Auto: a `Write` and a
/// `Bash` in the project, and a `Read`, which on Anthropic's route runs while
/// the reply streams. `Glob` and `TodoWrite` are on no list that refuses them
/// and run in the same reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_outside_the_agents_lists_is_refused() {
    let lists: [(&[&str], &[&str]); 3] = [
        (&["Glob", "TodoWrite"], &[]),
        (&[], &["Read", "Write", "Bash"]),
        // In both lists: removed.
        (
            &["Read", "Write", "Bash", "Glob", "TodoWrite"],
            &["Read", "Write", "Bash"],
        ),
    ];
    for (route, reply) in ROUTES {
        for (allowed, denied) in lists {
            let case = format!("{route}, allowed {allowed:?}, disallowed {denied:?}");
            let mut env = Env::new().await;
            env.config.allowed_tools = names(allowed);
            env.config.disallowed_tools = names(denied);
            std::fs::write(env.root.join("secret.txt"), "the secret").unwrap();
            env.insert_user_message("go").await;
            let provider = MockProvider::new(vec![
                reply(vec![
                    call("Read", json!({ "file_path": "secret.txt" })),
                    call("Write", json!({ "file_path": "w.txt", "content": "x" })),
                    call("Bash", json!({ "command": "touch b.txt" })),
                    call("Glob", json!({ "pattern": "*.txt" })),
                    call(
                        "TodoWrite",
                        json!({ "todos": [{ "content": "Look", "status": "in_progress" }] }),
                    ),
                ]),
                MockResponse::Text("Done.".into()),
            ]);

            let events = env.run_inference(&provider).await;

            for name in ["Read", "Write", "Bash"] {
                assert_eq!(result_of(&events, name), refusal(name), "{case}");
            }
            for made in ["w.txt", "b.txt"] {
                assert!(!env.root.join(made).exists(), "{case}: {made} was made");
            }
            let found = result_of(&events, "Glob");
            assert!(found.contains("secret.txt"), "{case}: {found}");
            let planned = result_of(&events, "TodoWrite");
            assert!(!planned.contains("No such tool"), "{case}: {planned}");
        }
    }
}

/// A sub-agent whose file has the lists, called on by the main agent.
/// `InvokeAgent`, which a sub-agent can't use, keeps its own answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agents_lists_hold() {
    let _lock = ENV_MUTEX.lock().await;
    // With whether the agent can activate skills, and so is told of them.
    let lists = [
        (json!({ "allowed_tools": ["Read"] }), false),
        (json!({ "disallowed_tools": ["Write", "Bash"] }), true),
        // In both lists: removed, as is a tool no sub-agent gets.
        (
            json!({
                "allowed_tools": ["Read", "Write", "Bash", "InvokeAgent"],
                "disallowed_tools": ["Write", "Bash"]
            }),
            false,
        ),
    ];
    for (lists, skills) in lists {
        let mut env = Env::new().await;
        let server = FakeLlmServer::spawn().await;
        env.config.base_url = server.url();
        let mut agent = json!({
            "name": "reader",
            "system_prompt": "You read.",
            "trust": "auto",
            "model": "stub"
        });
        let fields = agent.as_object_mut().unwrap();
        fields.extend(lists.as_object().unwrap().clone());
        let agents = env.root.join(".koda/agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(agents.join("reader.json"), agent.to_string()).unwrap();
        std::fs::write(env.root.join("notes.txt"), "the notes").unwrap();
        let script = json!([
            { "tool": "Write", "args": { "file_path": "w.txt", "content": "x" } },
            { "tool": "Bash", "args": { "command": "touch b.txt" } },
            { "tool": "InvokeAgent", "args": { "agent_name": "reader", "prompt": "you do it" } },
            { "tool": "Read", "args": { "file_path": "notes.txt" } },
            { "text": "Read it." }
        ]);
        server.mount_script_json(&script.to_string()).await;
        env.insert_user_message("have the reader do it").await;
        let provider = MockProvider::new(vec![
            MockResponse::tool_call(
                "InvokeAgent",
                json!({ "agent_name": "reader", "prompt": "do it" }),
            ),
            MockResponse::Text("Done.".into()),
        ]);

        env.run_inference(&provider).await;

        let requests = server.chat_messages().await;
        let last = requests.last().expect("the sub-agent asked its model");
        let prompt = last[0]["content"].as_str().unwrap();
        assert_eq!(prompt.contains("ActivateSkill"), skills, "{lists}");
        let bodies = openai::chat_requests(&server).await;
        let offered: Vec<&str> = bodies.last().unwrap()["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["function"]["name"].as_str())
            .collect();
        assert!(offered.contains(&"Read"), "{lists}: {offered:?}");
        for name in ["Write", "Bash", "InvokeAgent"] {
            assert!(!offered.contains(&name), "{lists}: {offered:?}");
        }
        let told: Vec<&str> = last
            .iter()
            .filter(|message| message["role"] == "tool")
            .filter_map(|message| message["content"].as_str())
            .collect();
        assert_eq!(told.len(), 4, "{lists}: {told:?}");
        assert_eq!(told[0], refusal("Write"), "{lists}");
        assert_eq!(told[1], refusal("Bash"), "{lists}");
        assert!(
            told[2].contains("cannot spawn further sub-agents"),
            "{lists}: {}",
            told[2]
        );
        assert!(told[3].contains("the notes"), "{lists}: {}", told[3]);
        for made in ["w.txt", "b.txt"] {
            assert!(!env.root.join(made).exists(), "{lists}: {made} was made");
        }
    }
}

/// A skill the agent couldn't activate restricts nothing: the call was
/// refused, so the agent keeps the tools it has. `code-review`, built in,
/// doesn't list `TodoWrite`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_skill_sets_no_tool_scope() {
    for (route, reply) in ROUTES {
        let mut env = Env::new().await;
        env.config.allowed_tools = names(&["TodoWrite"]);
        env.insert_user_message("go").await;
        let todos = json!({ "todos": [{ "content": "Look", "status": "in_progress" }] });
        let provider = MockProvider::new(vec![
            reply(vec![call(
                "ActivateSkill",
                json!({ "skill_name": "code-review" }),
            )]),
            reply(vec![call("TodoWrite", todos)]),
            MockResponse::Text("Done.".into()),
        ]);

        let events = env.run_inference(&provider).await;

        let told = result_of(&events, "ActivateSkill");
        assert_eq!(told, refusal("ActivateSkill"), "{route}");
        let planned = result_of(&events, "TodoWrite");
        assert!(!planned.contains("skill scope"), "{route}: {planned}");
        let notice = events.iter().find(|event| {
            matches!(event, EngineEvent::Info { message } if message.contains("tool scope"))
        });
        assert!(notice.is_none(), "{route}: {notice:?}");
    }
}

/// Where search goes through the shell, a skill that lists `Grep` gets `Bash`
/// to read with, but only for an agent that has it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_skill_gives_no_bash_to_an_agent_without_it() {
    for (route, reply) in ROUTES {
        for (denied, has_bash) in [(vec!["Bash"], false), (vec![], true)] {
            let mut env = Env::new().await;
            let skill = env.root.join(".koda/skills/finder");
            std::fs::create_dir_all(&skill).unwrap();
            std::fs::write(
                skill.join("SKILL.md"),
                "---\nname: finder\ndescription: Finds.\nallowed_tools: [Grep]\n---\nFind it.\n",
            )
            .unwrap();
            // Built again to find the skill.
            env.tools = koda_core::tools::ToolRegistry::with_trust_in(
                env.root.clone(),
                env.config.max_context_tokens,
                env.trust,
                env.config.koda_home.clone(),
            );
            env.tools.set_shell_search(true);
            env.config.disallowed_tools = names(&denied);
            env.insert_user_message("go").await;
            let provider = MockProvider::new(vec![
                reply(vec![call(
                    "ActivateSkill",
                    json!({ "skill_name": "finder" }),
                )]),
                reply(vec![call("Bash", json!({ "command": "echo hi" }))]),
                MockResponse::Text("Done.".into()),
            ]);

            let events = env.run_inference(&provider).await;

            let loaded = result_of(&events, "ActivateSkill");
            assert!(loaded.contains("Find it."), "{route}: {loaded}");
            let told = result_of(&events, "Bash");
            let refused = told == refusal("Bash");
            assert_eq!(refused, !has_bash, "{route}, has Bash {has_bash}: {told}");
        }
    }
}

/// An MCP server's tool is under the lists too.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_mcp_tool_runs_only_if_the_lists_have_it() {
    const TOOL: &str = "docs__lookup";
    let cases: [(&[&str], &[&str], bool); 7] = [
        (&[], &[], true),
        (&[TOOL], &[], true),
        (&[], &["Write"], true),
        (&["Read"], &[], false),
        (&[], &[TOOL], false),
        (&[TOOL], &["Write"], true),
        (&[TOOL], &[TOOL], false),
    ];
    for (route, reply) in ROUTES {
        for (allowed, denied, runs) in cases {
            let case = format!("{route}, allowed {allowed:?}, disallowed {denied:?}");
            let mut env = Env::new().await;
            env.config.allowed_tools = names(allowed);
            env.config.disallowed_tools = names(denied);
            let mut manager = koda_core::mcp::McpManager::new();
            manager
                .add_server("docs".into(), lookup_server())
                .await
                .expect("the server connects");
            env.tools
                .set_mcp_manager(std::sync::Arc::new(tokio::sync::RwLock::new(manager)));
            env.insert_user_message("look it up").await;
            let provider = MockProvider::new(vec![
                reply(vec![call(TOOL, json!({}))]),
                MockResponse::Text("Done.".into()),
            ]);

            let events = env.run_inference(&provider).await;

            let told = result_of(&events, TOOL);
            if runs {
                assert!(told.contains("looked up"), "{case}: {told}");
            } else {
                assert_eq!(told, refusal(TOOL), "{case}");
            }
        }
    }
}

/// An MCP server over stdio with one read-only tool, `lookup`.
#[cfg(unix)]
fn lookup_server() -> koda_core::mcp::config::McpServerConfig {
    const SERVER: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"test","version":"0.1.0"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"lookup","description":"Look something up.","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"looked up"}]}}\n' "$id" ;;
  esac
done
"#;
    koda_core::mcp::config::McpServerConfig {
        transport: koda_core::mcp::config::McpTransport::Stdio {
            command: "sh".into(),
            args: vec!["-c".into(), SERVER.into()],
            env: Default::default(),
            env_vars: Default::default(),
            cwd: None,
        },
        startup_timeout_sec: 30,
        tool_timeout_sec: 30,
        enabled_tools: None,
        disabled_tools: None,
        required: false,
        tool_input_schema_max_bytes: None,
        omit_tools_from: None,
        scopes: None,
    }
}
