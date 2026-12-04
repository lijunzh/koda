//! E2E tests: background sub-agents, as in Claude Code
//! (`InvokeAgent { run_in_background: true }`, `SendMessage`, `TaskStop`).

use std::time::Duration;

use koda_core::engine::EngineEvent;
use koda_test_utils::network::FakeLlmServer;
use koda_test_utils::{ENV_MUTEX, Env, MockProvider, MockResponse};

fn write_agent_config(env: &mut Env, server: &FakeLlmServer, name: &str) {
    // The sub-agent takes the session\'s provider; a project agent file
    // can\'t name its own.
    env.config.base_url = server.url();
    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join(format!("{name}.json")),
        serde_json::json!({
            "name": name,
            "system_prompt": "You are a lean test agent.",
            "skip_memory": true,
            "allowed_tools": [],
            "model": "stub"
        })
        .to_string(),
    )
    .unwrap();
}

fn result_of(events: &[EngineEvent], tool: &str) -> String {
    events
        .iter()
        .find_map(|e| match e {
            EngineEvent::ToolCallResult { name, output, .. } if name == tool => {
                Some(output.clone())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {tool} result in {events:#?}"))
}

/// The agent id in a start or continue message.
fn agent_id(output: &str) -> String {
    output
        .split_whitespace()
        .find(|w| koda_core::tools::bg_agents::BgAgents::is_agent_id(w))
        .unwrap_or_else(|| panic!("no agent id in {output:?}"))
        .to_string()
}

/// Wait until no background agent runs. Its notice may already be in the
/// conversation: a fast agent finishes before the parent's next step, which
/// then takes it.
async fn wait_idle(env: &Env) {
    let agents = env.tools.bg_registry.agents();
    for _ in 0..400 {
        if agents.running() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "the background agent never finished: {:?}",
        agents.snapshot()
    );
}

/// One more step, which delivers a notice still pending.
async fn next_step(env: &Env) {
    let provider = MockProvider::new(vec![MockResponse::Text("noted".into())]);
    env.run_inference(&provider).await;
}

/// The agent notices in the conversation.
async fn notices_in(env: &Env) -> Vec<String> {
    messages(env)
        .await
        .into_iter()
        .filter(|m| m.contains("<agent_notification"))
        .collect()
}

async fn messages(env: &Env) -> Vec<String> {
    use koda_state::session_store::SessionStore;
    env.db
        .load_context(&env.session_id)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|m| m.content)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_agent_returns_at_once_and_reports_by_notice() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    write_agent_config(&mut env, &server, "echo-agent");
    server
        .mount_script_json(r#"[{"text": "Echo: the auth module is fine"}]"#)
        .await;

    env.insert_user_message("check auth in the background")
        .await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({
                "agent_name": "echo-agent",
                "prompt": "review the auth module",
                "run_in_background": true,
            }),
        ),
        MockResponse::Text("Started; I'll report when it's done.".into()),
    ]);
    let events = env.run_inference(&provider).await;
    let started = result_of(&events, "InvokeAgent");
    assert!(started.contains("in the background"), "{started}");
    let id = agent_id(&started);

    wait_idle(&env).await;
    assert!(!env.tools.bg_registry.any_working());

    // A step tells the model, once.
    next_step(&env).await;
    next_step(&env).await;
    let all = notices_in(&env).await;
    assert_eq!(all.len(), 1, "told once: {all:#?}");
    let notice = &all[0];
    assert!(notice.contains(&format!("id=\"{id}\"")), "{notice}");
    assert!(notice.contains("status=\"completed\""), "{notice}");
    assert!(notice.contains("Echo: the auth module is fine"), "{notice}");
    assert!(!env.tools.bg_registry.has_notices());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_message_continues_a_finished_agent_with_its_conversation() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    write_agent_config(&mut env, &server, "echo-agent");
    server
        .mount_script_json(r#"[{"text": "first answer"}, {"text": "second answer"}]"#)
        .await;

    env.insert_user_message("go").await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({
                "agent_name": "echo-agent",
                "prompt": "look at A",
                "run_in_background": true,
            }),
        ),
        MockResponse::Text("waiting".into()),
    ]);
    let id = agent_id(&result_of(
        &env.run_inference(&provider).await,
        "InvokeAgent",
    ));
    wait_idle(&env).await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "SendMessage",
            serde_json::json!({"to": id, "message": "now look at B"}),
        ),
        MockResponse::Text("asked it".into()),
    ]);
    let events = env.run_inference(&provider).await;
    assert!(
        result_of(&events, "SendMessage").contains("continues in the background"),
        "{events:#?}"
    );
    wait_idle(&env).await;
    next_step(&env).await;
    let all = notices_in(&env).await;
    // One notice per run. (The test's small window may compact the
    // conversation, so they aren't checked in order.)
    assert_eq!(all.len(), 2, "one notice per run: {all:#?}");
    assert!(
        all.iter().all(|n| n.contains(&format!("id=\"{id}\""))),
        "{all:#?}"
    );
    for answer in ["first answer", "second answer"] {
        assert_eq!(
            all.iter().filter(|n| n.contains(answer)).count(),
            1,
            "{answer}: {all:#?}"
        );
    }

    // The second run saw the first: its request carries both prompts and
    // the first answer.
    let calls = server.chat_messages().await;
    assert_eq!(calls.len(), 2, "{calls:#?}");
    let second = serde_json::to_string(&calls[1]).unwrap();
    for part in ["look at A", "first answer", "now look at B"] {
        assert!(second.contains(part), "{part} missing from {second}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn task_stop_stops_a_background_agent_without_a_notice() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    write_agent_config(&mut env, &server, "slow-agent");
    // Its model takes far longer than the test.
    server
        .mount_chat_delayed(
            Duration::from_secs(30),
            serde_json::json!({"choices": [{"message": {"role": "assistant", "content": "late"}}]}),
        )
        .await;

    env.insert_user_message("go").await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({
                "agent_name": "slow-agent",
                "prompt": "take your time",
                "run_in_background": true,
            }),
        ),
        MockResponse::Text("started".into()),
    ]);
    let id = agent_id(&result_of(
        &env.run_inference(&provider).await,
        "InvokeAgent",
    ));
    assert!(env.tools.bg_registry.any_working());

    let provider = MockProvider::new(vec![
        MockResponse::tool_call("TaskStop", serde_json::json!({"task_id": id})),
        MockResponse::Text("stopped it".into()),
    ]);
    let events = env.run_inference(&provider).await;
    assert!(
        result_of(&events, "TaskStop").contains("Stopped background agent"),
        "{events:#?}"
    );
    assert!(!env.tools.bg_registry.any_working());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !env.tools.bg_registry.has_notices(),
        "a stopped agent isn't reported"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_message_to_an_unknown_agent_says_so() {
    let _lock = ENV_MUTEX.lock().await;
    let env = Env::new().await;
    env.insert_user_message("go").await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "SendMessage",
            serde_json::json!({"to": "a0123456789ab", "message": "hello"}),
        ),
        MockResponse::Text("ok".into()),
    ]);
    let events = env.run_inference(&provider).await;
    let out = result_of(&events, "SendMessage");
    assert!(out.contains("No background agent a0123456789ab"), "{out}");
}

/// A background agent's events reach the session's sink, live, as one of
/// its sub-agents': its run as its own session's turn (opened by
/// `SubAgentSession`, ended by `SubAgentEnd`), and what it spends, so the
/// session's usage and its breakdown by agent count it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_agents_run_reaches_the_session() {
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Recording(Mutex<Vec<(Option<String>, EngineEvent)>>);
    impl koda_core::engine::EngineSink for Recording {
        fn emit(&self, event: EngineEvent) {
            self.0.lock().unwrap().push((None, event));
        }
        fn emit_child(&self, parent: &str, event: EngineEvent) {
            self.0
                .lock()
                .unwrap()
                .push((Some(parent.to_string()), event));
        }
    }

    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    write_agent_config(&mut env, &server, "echo-agent");
    server.mount_script_json(r#"[{"text": "done"}]"#).await;
    let recording = Arc::new(Recording::default());
    let session: Arc<dyn koda_core::engine::EngineSink> = recording.clone();
    env.tools.set_session_sink(Arc::downgrade(&session));

    env.insert_user_message("go").await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({
                "agent_name": "echo-agent",
                "prompt": "look",
                "run_in_background": true,
            }),
        ),
        MockResponse::Text("started".into()),
    ]);
    let id = agent_id(&result_of(
        &env.run_inference(&provider).await,
        "InvokeAgent",
    ));
    wait_idle(&env).await;

    let seen = recording.0.lock().unwrap();
    let parent = format!("agent-{id}");
    assert!(
        seen.iter()
            .all(|(p, _)| p.as_deref() == Some(parent.as_str())),
        "all under the agent: {seen:?}"
    );
    assert!(
        seen.iter().any(|(_, e)| matches!(
            e,
            EngineEvent::SubAgentStart { agent_name } if agent_name == "echo-agent"
        )),
        "names the agent: {seen:?}"
    );
    assert_eq!(
        seen.iter()
            .filter(|(_, e)| matches!(e, EngineEvent::ModelUsage { .. }))
            .count(),
        1,
        "one model call, one usage: {seen:?}"
    );
    // Its run, as a turn of its own session: opened, its reply, ended.
    let at = |found: &dyn Fn(&EngineEvent) -> bool| {
        seen.iter()
            .position(|(_, e)| found(e))
            .unwrap_or_else(|| panic!("{seen:?}"))
    };
    let opened = at(&|e| {
        matches!(e, EngineEvent::SubAgentSession { agent_name, prompt, .. }
            if agent_name == "echo-agent" && prompt == "look")
    });
    let said = at(&|e| matches!(e, EngineEvent::TextDelta { .. }));
    let ended = at(&|e| {
        matches!(
            e,
            EngineEvent::SubAgentEnd {
                reason: koda_core::engine::TurnEndReason::Complete
            }
        )
    });
    assert!(opened < said && said < ended, "{seen:?}");
    drop(session);
}

/// Whether `pid` is a live process (a zombie waiting to be reaped is not).
fn alive(pid: u32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let stat = String::from_utf8_lossy(&out.stdout);
    !stat.trim().is_empty() && !stat.trim_start().starts_with('Z')
}

/// A process a sub-agent left running in the background stops when the
/// sub-agent ends, whether the parent waited for it or not. Each sub-agent
/// has its own process registry (`sub_agent_dispatch.rs`), which stops what
/// is still running when it is dropped; nothing is left that nobody watches.
async fn a_sub_agents_background_process_stops_when_it_ends(in_background: bool) {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    env.config.base_url = server.url();
    std::fs::create_dir_all(env.root.join(".koda/agents")).unwrap();
    std::fs::write(
        env.root.join(".koda/agents/server-agent.json"),
        serde_json::json!({
            "name": "server-agent",
            "system_prompt": "You are a lean test agent.",
            "skip_memory": true,
            "allowed_tools": ["Bash"],
            "model": "stub"
        })
        .to_string(),
    )
    .unwrap();
    server
        .mount_script_json(
            &serde_json::json!([
                {"tool": "Bash", "args": {"command": "sleep 300", "background": true}},
                {"text": "Started the server."}
            ])
            .to_string(),
        )
        .await;

    env.insert_user_message("start the server in a sub-agent")
        .await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({
                "agent_name": "server-agent",
                "prompt": "start the server",
                "run_in_background": in_background,
            }),
        ),
        MockResponse::Text("Done.".into()),
    ]);
    env.run_inference(&provider).await;
    if in_background {
        wait_idle(&env).await;
    }

    // The process id, from the Bash result the sub-agent's model was sent.
    let sent = serde_json::Value::from(server.chat_messages().await.concat()).to_string();
    let pid: u32 = sent
        .split("PID:")
        .nth(1)
        .and_then(|rest| {
            let digits: String = rest
                .trim_start_matches(|c: char| !c.is_ascii_digit())
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            digits.parse().ok()
        })
        .unwrap_or_else(|| panic!("the process never started: {sent}"));
    for _ in 0..100 {
        if !alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = std::process::Command::new("kill")
        .arg(pid.to_string())
        .status();
    panic!("PID {pid} still runs after its sub-agent ended");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agents_background_process_stops_when_it_returns() {
    a_sub_agents_background_process_stops_when_it_ends(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_sub_agents_process_stops_when_it_finishes() {
    a_sub_agents_background_process_stops_when_it_ends(true).await;
}

/// `SendMessage` to a running background agent reaches it before its next
/// model call, as a steer reaches the main agent: the agent runs the main
/// loop, and its command channel carries the message.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_message_reaches_a_running_agent_before_its_next_call() {
    use koda_test_utils::network::ResponseTemplate;
    use koda_test_utils::openai::sse_message;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    write_agent_config(&mut env, &server, "echo-agent");
    // Its first call takes a moment and searches; the second answers.
    let calls = AtomicUsize::new(0);
    server
        .mount_fn(
            "POST",
            r".*/chat/completions$",
            move |_| -> ResponseTemplate {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    return sse_message(
                        &serde_json::json!({"role": "assistant", "tool_calls": [{
                            "id": "g1",
                            "type": "function",
                            "function": {"name": "Glob", "arguments": "{\"pattern\":\"nope_*\"}"},
                        }]}),
                        30,
                        3,
                    )
                    .set_delay(Duration::from_millis(1_500));
                }
                sse_message(
                    &serde_json::json!({"role": "assistant", "content": "checked A and C"}),
                    30,
                    3,
                )
            },
        )
        .await;

    env.insert_user_message("go").await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({
                "agent_name": "echo-agent",
                "prompt": "look at A",
                "run_in_background": true,
            }),
        ),
        MockResponse::Text("started".into()),
    ]);
    let id = agent_id(&result_of(
        &env.run_inference(&provider).await,
        "InvokeAgent",
    ));
    // While its first call is out, a message.
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "SendMessage",
            serde_json::json!({"to": id, "message": "also look at C"}),
        ),
        MockResponse::Text("asked it".into()),
    ]);
    let events = env.run_inference(&provider).await;
    let sent = result_of(&events, "SendMessage");
    assert!(
        sent.contains("next step") || sent.contains("queued"),
        "{sent}"
    );
    wait_idle(&env).await;

    let calls = server.chat_messages().await;
    assert_eq!(calls.len(), 2, "{calls:#?}");
    let second = serde_json::to_string(&calls[1]).unwrap();
    assert!(second.contains("also look at C"), "{second}");
}
