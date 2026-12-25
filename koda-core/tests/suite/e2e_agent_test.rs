//! E2E tests: sub-agent invocation and caching.

use koda_core::engine::EngineEvent;
use koda_state::session_store::SessionStore;
use koda_test_utils::network::FakeLlmServer;
use koda_test_utils::{ENV_MUTEX, Env, MockProvider, MockResponse};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_sub_agent_invocation_e2e() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    env.config.base_url = server.url();

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("echo-agent.json"),
        serde_json::json!({
            "name": "echo-agent",
            "system_prompt": "You are a simple echo agent. Repeat back the user's prompt verbatim.",
            "allowed_tools": [],
            "model": "stub"
        })
        .to_string(),
    )
    .unwrap();
    server
        .mount_script_json(r#"[{"text": "Echo: review the auth module"}]"#)
        .await;

    env.insert_user_message("delegate to echo-agent").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({
                "agent_name": "echo-agent",
                "prompt": "review the auth module",
            }),
        ),
        MockResponse::Text("Sub-agent says: Echo: review the auth module".into()),
    ]);
    let events = env.run_inference(&provider).await;

    // **#1366 phase 1 (sync sub-agent dispatch)**: with the bg-spawn
    // path retired, the sub-agent's final output flows back the same
    // way every other tool's output does — as `ToolCallResult.output`
    // on the parent's `InvokeAgent` call. No more polling on
    // `ChildTaskUpdate` terminal status, no more `collect_bg_events_after`
    // race window. The pre-#1163 assertion shape is back, simpler.
    assert!(
        events.iter().any(
            |e| matches!(e, EngineEvent::SubAgentStart { agent_name } if agent_name == "echo-agent")
        ),
        "expected SubAgentStart for echo-agent (hoisted to dispatch \
         time, fires regardless of dispatch model), got: {events:#?}"
    );

    let invoke_output = events
        .iter()
        .find_map(|e| match e {
            EngineEvent::ToolCallResult { name, output, .. } if name == "InvokeAgent" => {
                Some(output.clone())
            }
            _ => None,
        })
        .expect("InvokeAgent must produce a ToolCallResult on the sync dispatch path");
    assert!(
        invoke_output.contains("Echo: review the auth module"),
        "echo-agent's final output should land in the InvokeAgent tool \
         result; got = {invoke_output:?}, events = {events:#?}"
    );

    // The parent's second mock response ("Sub-agent says: ...") still
    // fires — the parent's loop pulls it on iter 2 once it has the
    // spawn-confirmation tool result. The DB-side check holds.
    let last = env
        .db
        .last_assistant_message(&env.session_id)
        .await
        .unwrap();
    assert!(
        last.contains("Sub-agent says"),
        "final response should reference sub-agent output: {last}"
    );

    // Its status events name it, and the last says how it ended, so a
    // client can show and drop its row from the events alone.
    let updates: Vec<_> = events
        .iter()
        .cloned()
        .chain(env.bg_agents.drain_status_events())
        .filter_map(|e| match e {
            EngineEvent::ChildTaskUpdate {
                agent_name, status, ..
            } => Some((agent_name, status)),
            _ => None,
        })
        .collect();
    assert!(
        !updates.is_empty() && updates.iter().all(|(name, _)| name == "echo-agent"),
        "{updates:?}"
    );
    assert!(
        matches!(
            updates.last(),
            Some((_, koda_core::child_agent::AgentStatus::Completed { summary }))
                if summary.contains("Echo: review the auth module")
        ),
        "{updates:?}"
    );
}

/// Regression for koda#1101: the sub-agent dispatch loop forgot to
/// mark its assistant messages complete via `db.mark_message_complete`.
/// Because `load_context` filters out
/// `(role = 'assistant' AND completed_at IS NULL)` rows, every
/// iteration the sub-agent reloaded a context with **no assistant
/// turns** — then `prune_mismatched_tool_calls` orphan-pruned the
/// tool result rows, leaving only `[system, user]`. The sub-agent
/// re-issued the same tool call forever, previously hitting the
/// (now-removed, see #1110) iteration cap; today the same scenario
/// would terminate via `LoopDetector` consecutive-identical detection
/// or context exhaustion.
///
/// User-visible symptom (post-#1099 when paths actually rendered):
///
/// ```text
/// ● List /Users/lijun/repo
/// ● List /Users/lijun/repo
/// ● List /Users/lijun/repo
/// ... (repeats until LoopDetector hard-stop or Ctrl+C)
/// ```
///
/// This test scripts the sub-agent's mock provider to:
///   1. Issue a `ListSkills` tool call (no-arg, no-side-effect tool)
///   2. Reply with final text
///
/// If the bug is present, the sub-agent will burn its whole script
/// on repeated tool calls and never reach the text reply — OR the DB
/// will end up with assistant rows where `completed_at IS NULL`.
/// Either failure is asserted below.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sub_agent_marks_assistant_messages_complete_so_loop_progresses() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    env.config.base_url = server.url();

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("loop-test-agent.json"),
        serde_json::json!({
            "name": "loop-test-agent",
            "system_prompt": "You are a test agent. Call ListSkills then reply done.",
            "allowed_tools": ["ListSkills"],
            "model": "stub"
        })
        .to_string(),
    )
    .unwrap();

    // Sub-agent script: tool call, then final text. With the bug,
    // the sub-agent would reload a context missing the assistant
    // tool-call turn and re-issue the same call — burning the
    // second response on another tool call instead of the text.
    server
        .mount_script_json(
            r#"[
                {"tool_calls": [{"id": "tc_1", "name": "ListSkills", "arguments": "{}"}]},
                {"text": "sub-agent done"}
            ]"#,
        )
        .await;

    env.insert_user_message("delegate").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({
                "agent_name": "loop-test-agent",
                "prompt": "do the thing",
            }),
        ),
        MockResponse::Text("parent done".into()),
    ]);
    let events = env.run_inference(&provider).await;

    // **#1366 phase 1 (sync sub-agent dispatch)**: dispatch is
    // synchronous — by the time `run_inference` returns the sub-
    // agent has already created its DB session and persisted its
    // assistant rows. No need to wait on terminal `ChildTaskUpdate`
    // events anymore (the FG path doesn't emit them anyway). The
    // pre-#1163 wait-free assertion shape is back. We do still want
    // to confirm the sub-agent's session exists so the DB checks
    // below have something to read.
    let _ = events; // events vec retained only for symmetry / debug.

    // Find the sub-agent's session. `list_sessions` returns newest-first,
    // so the loop-test-agent session is at the top (created after the
    // parent test session, before the parent's final text response).
    let sessions = env.db.list_sessions(10, &env.root).await.unwrap();
    let sub_session = sessions
        .iter()
        .find(|s| s.agent_name == "loop-test-agent")
        .unwrap_or_else(|| {
            panic!(
                "loop-test-agent session must exist; got: {:?}",
                sessions.iter().map(|s| &s.agent_name).collect::<Vec<_>>()
            )
        });

    // Direct DB-level assertion: load_context applies the same filter
    // the sub-agent's loop applies. If any assistant row has
    // `completed_at IS NULL`, it'll be missing here, which is the
    // exact mechanism that caused the loop spin.
    let context = env.db.load_context(&sub_session.id).await.unwrap();
    let assistant_turns = context
        .iter()
        .filter(|m| matches!(m.role, koda_state::session_store::Role::Assistant))
        .count();
    assert!(
        assistant_turns >= 1,
        "sub-agent's load_context must include at least one assistant turn; found {assistant_turns}. \
         Pre-fix this was zero because mark_message_complete was never called, so every iteration \
         the sub-agent saw `[system, user]` only and re-issued the same tool call. Context: {context:#?}"
    );

    // Belt-and-suspenders: load_all_messages bypasses the completed_at
    // filter, so any drift between the two counts pinpoints incomplete
    // assistant rows even if `assistant_turns` happens to be ≥1
    // for some other reason.
    let all = env.db.load_all_messages(&sub_session.id).await.unwrap();
    let all_assistant = all
        .iter()
        .filter(|m| matches!(m.role, koda_state::session_store::Role::Assistant))
        .count();
    assert_eq!(
        all_assistant, assistant_turns,
        "every assistant row in the sub-agent session must be visible to load_context; \
         all={all_assistant}, filtered={assistant_turns}. Drift = some assistant rows have \
         completed_at IS NULL = the loop-spin bug is back."
    );
}

/// **#1369**: when a sub-agent's final LLM response comes back with
/// neither tool calls nor text content (a documented Gemini behavior
/// after long tool chains, but reachable from any provider per
/// `providers/{anthropic,gemini,openai_compat}.rs` which all
/// normalize empty content to `None`), the dispatcher must NOT
/// surface the literal sentinel `"(no output)"` as the sub-agent's
/// answer. Pre-fix, that sentinel propagated as the InvokeAgent
/// tool result — the parent then either (a) treated `(no output)`
/// as the sub-agent's actual conclusion, (b) re-invoked the agent
/// hoping for a real answer (the user-reported symptom from the
/// #1366 phase-1 validation), or (c) eventually hit the same
/// empty-response edge in the parent's own loop. Post-fix the
/// dispatcher walks backward through the sub-agent's assistant
/// history for the most recent non-empty text, as Claude Code does.
///
/// The unit tests in `sub_agent_dispatch::recover_last_assistant_text_tests`
/// pin the helper's contract directly. This e2e pins the *integration*:
/// that the dispatcher actually calls the helper at the right
/// site and that the recovered text reaches the parent's
/// InvokeAgent tool result intact, not the bare sentinel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sub_agent_empty_final_response_falls_back_to_recovered_text() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    env.config.base_url = server.url();

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("recovery-agent.json"),
        serde_json::json!({
            "name": "recovery-agent",
            "system_prompt": "You are a test agent. Investigate then report findings.",
            "allowed_tools": ["ListSkills"],
            "model": "stub"
        })
        .to_string(),
    )
    .unwrap();

    // Sub-agent script: iter 1 makes a tool call, then the queue
    // exhausts. MockProvider's exhaustion path yields
    //     LlmResponse { content: Some(""), tool_calls: vec![] }
    // which is exactly the empty-response shape #1369 fixes.
    //
    // We deliberately DON'T script an intermediate text response
    // because the sub-agent loop returns immediately when it sees
    // a no-tool-calls + non-empty-text response (`if response.
    // tool_calls.is_empty()` branch in `execute_sub_agent`). With
    // only mock-provider primitives (Text OR ToolCalls, not both
    // mixed in one response), the only way to actually reach the
    // empty-final-response branch with prior text in the history
    // would require a `TextWithToolCalls` mock variant we don't
    // have. So this e2e exercises the OTHER half of the fix —
    // the no-recoverable-text path that surfaces the structured
    // marker. The helper unit tests in
    // `sub_agent_dispatch::recover_last_assistant_text_tests`
    // pin the with-recoverable-text path directly, which is the
    // common case at runtime.
    //
    // What this test catches:
    //   - regression that re-introduces `unwrap_or_else(|| "(no output)")`
    //   - regression that drops the structured marker
    //   - regression that lets the dispatcher hang or panic on
    //     `LlmResponse { content: Some(""), tool_calls: vec![] }`
    server
        .mount_script_json(
            r#"[
                {"tool": "ListSkills", "args": {}}
            ]"#,
        )
        .await;

    env.insert_user_message("delegate to recovery-agent").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({
                "agent_name": "recovery-agent",
                "prompt": "investigate",
            }),
        ),
        MockResponse::Text("parent done".into()),
    ]);
    let events = env.run_inference(&provider).await;

    let invoke_output = events
        .iter()
        .find_map(|e| match e {
            EngineEvent::ToolCallResult { name, output, .. } if name == "InvokeAgent" => {
                Some(output.clone())
            }
            _ => None,
        })
        .expect("InvokeAgent must produce a ToolCallResult on the sync dispatch path");

    // The literal sentinel must NEVER reach the parent. This is the
    // exact regression guard — the user-reported symptom from the
    // #1366 phase-1 validation was the parent looping on this string.
    // If a future refactor accidentally re-introduces the
    // `unwrap_or_else(|| "(no output)".to_string())` pattern, this
    // assertion catches it before the bug ships.
    assert!(
        !invoke_output.contains("(no output)"),
        "#1369: the literal sentinel '(no output)' must never surface as a \
         sub-agent answer \u{2014} it's a structural-failure marker, not content. \
         Got = {invoke_output:?}"
    );

    // The structured marker must surface instead. We pin a couple of
    // load-bearing phrases (not the exact wording \u2014 that's allowed to
    // evolve) so the marker stays actionable: it must name the agent,
    // mention that no text was produced, and hint at the cause.
    assert!(
        invoke_output.contains("recovery-agent")
            && invoke_output.contains("without producing any text response"),
        "#1369: when no prior assistant text exists to recover, the dispatcher \
         must surface a structured marker that names the agent and explains \
         why no answer is available. Got = {invoke_output:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_sub_agent_cache_hit_skips_llm() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    env.config.base_url = server.url();

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("echo-agent.json"),
        serde_json::json!({
            "name": "echo-agent",
            "system_prompt": "You are a simple echo agent.",
            "allowed_tools": [],
            "model": "stub"
        })
        .to_string(),
    )
    .unwrap();
    server
        .mount_script_json(r#"[{"text": "cached result"}]"#)
        .await;
    env.insert_user_message("call the agent twice").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({"agent_name": "echo-agent", "prompt": "do the thing"}),
        ),
        // Sub-agents are synchronous (#1366): the first call has already
        // stored its result in the sub-agent cache when it returns, so the
        // second identical call needs no barrier to hit the cache.
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({"agent_name": "echo-agent", "prompt": "do the thing"}),
        ),
        MockResponse::Text("Done with both calls.".into()),
    ]);
    let events = env.run_inference(&provider).await;

    let cache_hit = events
        .iter()
        .any(|e| matches!(e, EngineEvent::Info { message } if message.contains("cache hit")));
    assert!(cache_hit, "expected cache hit event, got: {events:?}");

    let last = env
        .db
        .last_assistant_message(&env.session_id)
        .await
        .unwrap();
    assert!(
        last.contains("Done with both calls"),
        "should complete with final response: {last}"
    );
}

// ── skip_memory isolation (#769) ────────────────────────────────────────────

/// Helper: creates `agents/<name>.json` under `env.root`.
fn write_agent_config(env: &mut Env, server: &FakeLlmServer, name: &str, skip_memory: bool) {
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
            "skip_memory": skip_memory,
            "allowed_tools": [],
            "model": "stub"
        })
        .to_string(),
    )
    .unwrap();
}

/// Runs one InvokeAgent call via the outer provider and returns the messages
/// of each request the sub-agent sent to `server`.
///
/// The sub-agent runs inside the parent's `InvokeAgent` call (#1366), so
/// its calls are recorded by the time `run_inference` returns.
async fn invoke_agent_and_take_calls(
    env: &Env,
    server: &FakeLlmServer,
    agent_name: &str,
) -> Vec<Vec<serde_json::Value>> {
    env.insert_user_message(&format!("call {agent_name}")).await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({"agent_name": agent_name, "prompt": "go"}),
        ),
        MockResponse::Text("done".into()),
    ]);
    env.run_inference(&provider).await;
    server.chat_messages().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skip_memory_excludes_project_memory_from_sub_agent() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;

    // Write a distinctive sentinel to the project memory file.
    std::fs::write(env.root.join("AGENTS.md"), "SENTINEL_XYZ").unwrap();
    write_agent_config(&mut env, &server, "lean-agent", /* skip_memory */ true);
    server.mount_script_json(r#"[{"text": "sub done"}]"#).await;
    let calls = invoke_agent_and_take_calls(&env, &server, "lean-agent").await;

    // Without this, the absence check below would pass on no calls at all.
    assert!(!calls.is_empty(), "the sub-agent never called its provider");
    let all_content: String = calls
        .iter()
        .flatten()
        .filter_map(|m| m["content"].as_str())
        .collect();
    assert!(
        !all_content.contains("SENTINEL_XYZ"),
        "skip_memory: true must exclude project memory from sub-agent system prompt; got:\n{all_content}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_skip_memory_project_memory_reaches_sub_agent() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;

    // Same sentinel — but this agent does NOT skip memory.
    std::fs::write(env.root.join("AGENTS.md"), "SENTINEL_XYZ").unwrap();
    write_agent_config(
        &mut env,
        &server,
        "full-agent",
        /* skip_memory */ false,
    );
    server.mount_script_json(r#"[{"text": "sub done"}]"#).await;
    let calls = invoke_agent_and_take_calls(&env, &server, "full-agent").await;

    assert!(
        !calls.is_empty(),
        "sub-agent provider should have been called"
    );
    let all_content: String = calls
        .iter()
        .flatten()
        .filter_map(|m| m["content"].as_str())
        .collect();
    assert!(
        all_content.contains("SENTINEL_XYZ"),
        "skip_memory: false must include project memory in sub-agent system prompt; got:\n{all_content}"
    );
}

/// A sub-agent's request opens as the main agent's does: the instruction
/// files' block. A `MEMORY.md` Koda used to keep notes in is not read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agents_request_opens_with_the_instructions() {
    const INSTRUCTIONS_BLOCK: &str = "<system-reminder>\n## Project Memory\nInstructions and \
        tips from the project's memory files and the user's global memory. They take \
        precedence over the general guidance in the system prompt; the user's direct \
        instructions take precedence over them.\nUse tabs.\n</system-reminder>";
    /// The first user message of the last request the sub-agent sent.
    fn first_user_message(calls: &[Vec<serde_json::Value>]) -> String {
        let request = calls.last().expect("the sub-agent called its provider");
        let first = request
            .iter()
            .find(|m| m["role"] == "user")
            .expect("a user message");
        first["content"].as_str().expect("text").to_string()
    }

    // The session's Koda folder is the test's own, never the real one.
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    std::fs::write(env.root.join("AGENTS.md"), "Use tabs.").unwrap();
    let old_notes = env.koda_home.join("memories/MEMORY.md");
    std::fs::create_dir_all(old_notes.parent().unwrap()).unwrap();
    std::fs::write(&old_notes, "- the CI is slow on Mondays\n").unwrap();
    write_agent_config(
        &mut env,
        &server,
        "full-agent",
        /* skip_memory */ false,
    );
    server.mount_script_json(r#"[{"text": "sub done"}]"#).await;

    let calls = invoke_agent_and_take_calls(&env, &server, "full-agent").await;
    assert_eq!(
        first_user_message(&calls),
        format!("{INSTRUCTIONS_BLOCK}\n\ngo")
    );
}

// ── #1022 B7 (revised): sub-agents cannot spawn sub-agents ─────────────────

/// If a sub-agent's model emits `InvokeAgent` anyway (rogue, scripted,
/// or just confused), the dispatch loop short-circuits with a clean
/// refusal rather than recursing or returning the registry's confusing
/// `success=false` boilerplate. The sub-agent then continues and
/// produces its final text response.
///
/// This is the regression test for the original B7 bug where nested
/// `InvokeAgent` fell through to a registry stub returning
/// `"InvokeAgent is handled by the inference loop."` — and for the
/// stack-overflow risk that allowing real recursion would have created.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sub_agent_invoke_agent_is_refused_with_clear_message() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;

    write_agent_config(
        &mut env,
        &server,
        "would-recurse",
        /* skip_memory */ true,
    );

    // Sub-agent's mock plays two responses in order: it first tries to
    // call `InvokeAgent` (which should be refused), then emits its
    // final text. The refusal must not abort the sub-agent.
    //
    server.mount_script_json(r#"[{"tool": "InvokeAgent", "args": {"agent_name": "would-recurse", "prompt": "recurse"}}, {"text": "final after refusal"}]"#).await;

    env.insert_user_message("delegate").await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({"agent_name": "would-recurse", "prompt": "go", "background": false}),
        ),
        MockResponse::Text("parent done".into()),
    ]);
    let _events = env.run_inference(&provider).await;

    // The sub-agent's final text reached the parent — i.e. the refusal
    // did not abort the sub-agent loop, and the parent received a
    // useful result.
    let last = env
        .db
        .last_assistant_message(&env.session_id)
        .await
        .unwrap();
    assert!(
        last.contains("parent done"),
        "parent must complete after sub-agent refusal cycle; got: {last}"
    );
}

// ── A sub-agent's step limit (`max_iterations`, Claude Code's `maxTurns`) ──

/// A sub-agent that keeps calling tools stops at its agent file's
/// `max_iterations`, as the main loop stops at its own limit, and its
/// answer comes back marked partial, as Claude Code returns a sub-agent cut
/// off at its `maxTurns`. Nobody is asked to extend it: the main loop's
/// step-limit prompt never reaches the parent's client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agent_stops_at_its_limit_and_says_its_answer_is_partial() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    env.config.base_url = server.url();

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("spinner.json"),
        serde_json::json!({
            "name": "spinner",
            "system_prompt": "You are a test agent that loves Glob.",
            "allowed_tools": ["Glob"],
            "max_iterations": 3,
            "model": "stub"
        })
        .to_string(),
    )
    .unwrap();
    // More tool calls than the limit allows, then text it never reaches.
    server
        .mount_script_json(
            r#"[
            {"tool": "Glob", "args": {"pattern": "nope_a_*"}},
            {"tool": "Glob", "args": {"pattern": "nope_b_*"}},
            {"tool": "Glob", "args": {"pattern": "nope_c_*"}},
            {"tool": "Glob", "args": {"pattern": "nope_d_*"}},
            {"text": "Never reached."}
        ]"#,
        )
        .await;
    env.insert_user_message("delegate to spinner").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({"agent_name": "spinner", "prompt": "search broadly"}),
        ),
        MockResponse::Text("Sub-agent reported back.".into()),
    ]);
    let events = env.run_inference(&provider).await;

    let invoke_output = events
        .iter()
        .find_map(|e| match e {
            EngineEvent::ToolCallResult { name, output, .. } if name == "InvokeAgent" => {
                Some(output.clone())
            }
            _ => None,
        })
        .expect("InvokeAgent must produce a result");
    assert!(
        invoke_output.contains("[partial: sub-agent 'spinner' stopped at its limit of 3 steps"),
        "{invoke_output}"
    );
    let globs = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                EngineEvent::ChildAgentActivity {
                    kind: koda_core::engine::event::ChildAgentActivityKind::ToolStart { tool_name, .. },
                    ..
                } if tool_name == "Glob"
            )
        })
        .count();
    assert_eq!(globs, 3, "one Glob per step, none past the limit");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EngineEvent::LoopCapReached { .. })),
        "the parent's client is never asked to extend a sub-agent"
    );
    assert_eq!(server.chat_messages().await.len(), 3, "three model calls");
}

/// A sub-agent the loop guard stops never gave an answer: the line it wrote
/// beside its last tool call is a note on the way, not one. Codex returns
/// only a reply that ended the turn (`last_agent_message`), nothing for a
/// turn that stopped short of one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agent_stopped_by_the_loop_guard_returns_no_note_as_its_answer() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    env.config.base_url = server.url();

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("looper.json"),
        serde_json::json!({
            "name": "looper",
            "system_prompt": "You are a test agent that repeats itself.",
            "allowed_tools": ["Glob"],
            "model": "stub"
        })
        .to_string(),
    )
    .unwrap();
    // The same call every step, with a line beside it, until the guard
    // stops the run.
    let calls = std::sync::atomic::AtomicUsize::new(0);
    server
        .mount_fn("POST", r".*/chat/completions$", move |_| {
            let n = calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            koda_test_utils::openai::sse_message(
                &serde_json::json!({
                    "role": "assistant",
                    "content": "Let me look once more.",
                    "tool_calls": [{
                        "id": format!("glob-{n}"),
                        "type": "function",
                        "function": {
                            "name": "Glob",
                            "arguments": serde_json::json!({"pattern": "nope_*"}).to_string(),
                        },
                    }],
                }),
                30,
                3,
            )
        })
        .await;
    env.insert_user_message("delegate to looper").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({"agent_name": "looper", "prompt": "find it"}),
        ),
        MockResponse::Text("Sub-agent reported back.".into()),
    ]);
    let events = env.run_inference(&provider).await;

    let invoke_output = events
        .iter()
        .find_map(|e| match e {
            EngineEvent::ToolCallResult { name, output, .. } if name == "InvokeAgent" => {
                Some(output.clone())
            }
            _ => None,
        })
        .expect("InvokeAgent must produce a result");
    assert!(
        !invoke_output.contains("Let me look once more."),
        "a note beside a tool call came back as the answer: {invoke_output}"
    );
    assert!(
        invoke_output.contains("sub-agent 'looper'") && invoke_output.contains("loop guard"),
        "{invoke_output}"
    );
}

/// A turn's sub-agent is charged to the turn's token budget and stops when
/// it is spent, but the wrap-up is the main loop's, as Codex charges a
/// child's tokens to the root's goal and steers only the root's thread. The
/// child whose call crossed 90% isn't told; the parent is, at its next call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agent_leaves_the_turns_wrap_up_to_the_main_loop() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    env.config.base_url = server.url();

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("reader.json"),
        serde_json::json!({
            "name": "reader",
            "system_prompt": "You are a test agent that reads.",
            "allowed_tools": ["Glob"],
            "model": "stub"
        })
        .to_string(),
    )
    .unwrap();
    // The child's first call takes the turn past 90% of its budget; its
    // second answers.
    let calls = std::sync::atomic::AtomicUsize::new(0);
    server
        .mount_fn("POST", r".*/chat/completions$", move |_| {
            let (message, prompt) = match calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) {
                0 => (
                    serde_json::json!({"role": "assistant", "tool_calls": [{
                        "id": "glob-1",
                        "type": "function",
                        "function": {
                            "name": "Glob",
                            "arguments": serde_json::json!({"pattern": "*.txt"}).to_string(),
                        },
                    }]}),
                    18_000,
                ),
                _ => (
                    serde_json::json!({"role": "assistant", "content": "Found nothing."}),
                    30,
                ),
            };
            koda_test_utils::openai::sse_message(&message, prompt, 3)
        })
        .await;
    env.insert_user_message("delegate to reader").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({"agent_name": "reader", "prompt": "look"}),
        ),
        MockResponse::Text("Done.".into()),
    ]);
    env.config.turn_token_budget = Some(20_000);
    let (result, _) = env.run_inference_result(&provider).await;
    result.unwrap();

    let wrap_up = |text: &str| text.contains("Wrap up now");
    let child = server.chat_messages().await;
    assert_eq!(child.len(), 2, "two child calls");
    assert!(
        !child.iter().flatten().any(|m| wrap_up(&m.to_string())),
        "the child was told to wrap up: {child:#?}"
    );
    let parent = provider.recorded_calls();
    assert_eq!(parent.len(), 2, "two parent calls");
    assert!(
        parent[1]
            .iter()
            .any(|m| m.content.as_deref().is_some_and(wrap_up)),
        "the parent wasn't told to wrap up: {:#?}",
        parent[1]
    );
}

// ── #1232 §3a: pre-flight context-budget check ──────────────────────────────

/// When the resolved sub-agent context (system + tools + prompt) exceeds the
/// model's `max_context_tokens`, dispatch must bail BEFORE any LLM call with
/// an actionable breakdown — not let the user see a raw upstream 400.
///
/// We trigger the gate by setting `max_context_tokens: 50` in the agent
/// JSON. The system prompt + 1 inherited tool + the user prompt easily
/// blow past 50 tokens, so the pre-flight tripwire fires on the first
/// iteration. (`max_context_tokens` is per-agent, not parent-inherited
/// — it comes from `ModelSettings::defaults_for(model)` unless the agent
/// JSON overrides it.)
///
/// Asserts:
///   * the sub-agent's `InvokeAgent` tool result mentions the over-budget
///     condition (the actionable error the model sees on its next turn);
///   * a `ChildAgentActivity` activity message tagged with the pre-flight
///     summary is emitted so the overlay (#1232 §1) shows the failure
///     reason instead of just a silent "agent finished" row;
///   * NO mock provider call was ever made — the gate fires before
///     `provider.chat(...)`. Pre-PR, the dispatch would have plowed ahead
///     and the user would have seen the upstream 400.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sub_agent_preflight_bails_when_context_exceeds_window() {
    let _lock = ENV_MUTEX.lock().await;
    // Sub-agent's `max_context_tokens` does NOT inherit from the parent
    // (config.rs builds it from `ModelSettings::defaults_for(model)`).
    // Set the budget directly in the agent JSON so the gate has a knob
    // to trip on.
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    env.config.base_url = server.url();

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("over-budget-agent.json"),
        serde_json::json!({
            "name": "over-budget-agent",
            "system_prompt": "You are a moderately verbose agent. \
                              Take your time, think step by step, and \
                              explain your reasoning carefully before \
                              answering. This system prompt alone is \
                              already large enough to blow a tiny \
                              context window many times over.",
            "allowed_tools": [],
            "model": "stub",
            // 50-token budget is small enough that the system prompt
            // alone busts it. Pre-flight tripwire fires first iteration.
            "max_context_tokens": 50
        })
        .to_string(),
    )
    .unwrap();

    // If the gate fails to fire, this MockProvider would be hit and the
    // test would still pass for the wrong reason. Set a sentinel response
    // that, if observed in the final transcript, proves the bypass.
    server
        .mount_script_json(r#"[{"text": "BYPASSED_PREFLIGHT_GATE"}]"#)
        .await;
    env.insert_user_message("delegate to the over-budget agent")
        .await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({
                "agent_name": "over-budget-agent",
                "prompt": "do the thing",
            }),
        ),
        MockResponse::Text("done".into()),
    ]);
    let events = env.run_inference(&provider).await;

    // **#1366 phase 1 (sync sub-agent dispatch)**: pre-flight runs
    // inline on the parent's task. The `Info { "context pre-flight
    // failed" }` event surfaces as `ChildAgentActivity { kind: Info
    // { message } }` via the FG path's `FgForwardingSink`. The
    // actionable error itself flows back as `ToolCallResult.output`
    // on the parent's `InvokeAgent` call — the dispatcher's `Err(e)`
    // arm formats it as `"Error invoking sub-agent: {chain}"`.

    // 1. The pre-flight Info event must surface so the overlay shows
    //    the failure reason. Pin substrings the dispatcher emits.
    //    Accept either the raw form (legacy parent-sink path, kept as
    //    a defensive check) OR the forwarded ChildAgentActivity form.
    let preflight_signal = events.iter().any(|e| match e {
        EngineEvent::ChildAgentActivity {
            kind: koda_core::engine::event::ChildAgentActivityKind::Info { message },
            ..
        } => message.contains("context pre-flight failed"),
        EngineEvent::Info { message } => message.contains("context pre-flight failed"),
        _ => false,
    });
    assert!(
        preflight_signal,
        "expected pre-flight failed Info event (raw or forwarded as \
         ChildAgentActivity); got events: {events:#?}"
    );

    // 2. The sub-agent's actionable error must land on the parent's
    //    `InvokeAgent` tool result.
    let invoke_output = events
        .iter()
        .find_map(|e| match e {
            EngineEvent::ToolCallResult { name, output, .. } if name == "InvokeAgent" => {
                Some(output.clone())
            }
            _ => None,
        })
        .expect("InvokeAgent must produce a ToolCallResult on the sync dispatch path");
    assert!(
        invoke_output.contains("context exceeds model window")
            || invoke_output.contains("pre-flight"),
        "InvokeAgent tool result must surface the pre-flight bail; got: {invoke_output}"
    );

    // 3. The sub-agent's MockProvider must NOT have been hit. If our
    //    sentinel ever appears in the assistant transcript, the gate
    //    was bypassed.
    let last = env
        .db
        .last_assistant_message(&env.session_id)
        .await
        .unwrap_or_default();
    assert!(
        !last.contains("BYPASSED_PREFLIGHT_GATE"),
        "sub-agent's mock provider was reached \u{2014} pre-flight gate bypassed! transcript: {last}"
    );
}

/// Negative case: a generously-budgeted sub-agent must NOT be tripped by
/// the pre-flight gate. Catches a regression where the heuristic over-counts
/// and starts blocking legitimately-sized invocations.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sub_agent_preflight_passes_under_normal_budget() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::builder().max_context_tokens(200_000).build().await;
    let server = FakeLlmServer::spawn().await;
    env.config.base_url = server.url();

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("normal-agent.json"),
        serde_json::json!({
            "name": "normal-agent",
            "system_prompt": "You are helpful.",
            "allowed_tools": [],
            "model": "stub"
        })
        .to_string(),
    )
    .unwrap();

    server.mount_script_json(r#"[{"text": "ok"}]"#).await;
    env.insert_user_message("delegate to normal-agent").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({
                "agent_name": "normal-agent",
                "prompt": "hi",
                "background": false
            }),
        ),
        MockResponse::Text("done".into()),
    ]);
    let events = env.run_inference(&provider).await;

    let preflight_failed = events.iter().any(|e| {
        matches!(
            e,
            EngineEvent::Info { message } if message.contains("context pre-flight failed")
        )
    });
    assert!(
        !preflight_failed,
        "200k budget must not trip the gate \u{2014} regression! got events: {events:?}"
    );
}

// ── #1232 §5: required `agent_name` ─────────────────────────────────────────

/// When the model emits `InvokeAgent` without `agent_name`, dispatch must
/// surface an actionable validation error (with the available-agent list)
/// instead of silently routing to `task` — the bug-review session showed
/// 10/10 calls hit the silent-default path, so every "Rust code architect"
/// / "security specialist" prompt was actually answered by the generic
/// worker.
///
/// Asserts:
///   * the InvokeAgent tool result is an error string mentioning
///     `'agent_name' is required` (the runtime backstop bailed);
///   * the error string lists at least one built-in agent name
///     (so the model can self-correct on the next turn).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invoke_agent_without_agent_name_is_rejected_with_actionable_error() {
    let _lock = ENV_MUTEX.lock().await;
    let env = Env::new().await;

    env.insert_user_message("call without agent_name").await;

    let provider = MockProvider::new(vec![
        // No `agent_name` field — the silently-defaulted path pre-#1232 §5.
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({
                "prompt": "do something",
                "background": false,
            }),
        ),
        MockResponse::Text("acknowledged".into()),
    ]);
    let events = env.run_inference(&provider).await;

    let invoke_result = events
        .iter()
        .find_map(|e| match e {
            EngineEvent::ToolCallResult { name, output, .. } if name == "InvokeAgent" => {
                Some(output.clone())
            }
            _ => None,
        })
        .expect("InvokeAgent tool result must be present");

    assert!(
        invoke_result.contains("'agent_name' is required"),
        "result must surface the required-field error; got: {invoke_result}"
    );
    // The hint must list available agents so the model can self-correct.
    // Don't pin a specific name beyond `task` (always present as a built-in)
    // — discovery output is environment-sensitive.
    assert!(
        invoke_result.contains("task"),
        "error must list `task` in the available agents hint; got: {invoke_result}"
    );
}

/// A sub-agent's session stores the context of its run, as a Codex
/// sub-agent's thread records its own: its own model and the trust it
/// was clamped to, under the parent's `InvokeAgent` call. The session
/// itself stores where it ran, in which mode and at which effort, which
/// resuming it by its id goes back to: its history went to the default
/// provider instead, and a read-only agent's went on in Auto.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agent_session_stores_its_own_context() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    env.config.base_url = server.url();
    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("reader.json"),
        serde_json::json!({
            "name": "reader",
            "system_prompt": "You read.",
            "model": "stub",
            "model": "sub-model",
            "reasoning_effort": "low",
            "trust": "plan"
        })
        .to_string(),
    )
    .unwrap();
    server.mount_script_json(r#"[{"text": "read it"}]"#).await;
    env.insert_user_message("delegate to reader").await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({"agent_name": "reader", "prompt": "read"}),
        ),
        MockResponse::Text("done".into()),
    ]);
    let events = env.run_inference(&provider).await;
    let call_id = events
        .iter()
        .find_map(|e| match e {
            EngineEvent::ToolCallStart { id, name, .. } if name == "InvokeAgent" => {
                Some(id.clone())
            }
            _ => None,
        })
        .expect("an InvokeAgent call");

    let (child,): (String,) =
        sqlx::query_as("SELECT session_id FROM session_metadata WHERE key = ? AND value = ?")
            .bind(koda_state::session_store::PARENT_SESSION_KEY)
            .bind(&env.session_id)
            .fetch_one(env.db.pool())
            .await
            .unwrap();
    let contexts: Vec<koda_state::session_store::TurnContextItem> = env
        .db
        .load_turn_records(&child)
        .await
        .unwrap()
        .into_iter()
        .filter(|record| record.kind == koda_state::session_store::TURN_CONTEXT_KIND)
        .map(|record| serde_json::from_str(&record.payload).unwrap())
        .collect();

    assert_eq!(contexts.len(), 1, "{contexts:#?}");
    let context = &contexts[0];
    assert_eq!(context.turn_id, call_id);
    assert_eq!(context.agent_name, "reader");
    assert_eq!(context.model, "sub-model");
    assert_eq!(context.trust_mode, "plan");
    assert!(context.system_prompt_sha256.is_some());

    let sessions = env.db.list_sessions(10, &env.root).await.unwrap();
    let stored = sessions.into_iter().find(|s| s.id == child).unwrap();
    let provider = env.config.provider_type.to_string();
    assert_eq!(stored.provider, Some(provider));
    assert_eq!(stored.base_url, Some(server.url()));
    assert_eq!(stored.model.as_deref(), Some("sub-model"));
    assert_eq!(stored.mode.as_deref(), Some("plan"));
    let effort = koda_state::session_store::EFFORT_KEY;
    let effort = env.db.get_metadata(&child, effort).await.unwrap();
    assert_eq!(effort.as_deref(), Some("low"));
}

/// Two sub-agents from one batch of tool calls run at the same time, and
/// each plays its own script on the shared stub server: neither takes the
/// other's replies, whatever the timing. Each agent's system prompt lists
/// both agents, so the scripts are keyed on how the prompt begins.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_sub_agents_each_play_their_own_script() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::builder()
        .trust(koda_core::trust::TrustMode::Auto)
        .build()
        .await;
    let server = FakeLlmServer::spawn().await;
    env.config.base_url = server.url();
    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    for (name, marker) in [("alpha", "ALPHA-AGENT"), ("beta", "BETA-AGENT")] {
        std::fs::write(
            agents_dir.join(format!("{name}.json")),
            serde_json::json!({
                "name": name,
                "system_prompt": format!("You are {marker}."),
                "allowed_tools": ["ListSkills"],
                "model": "stub"
            })
            .to_string(),
        )
        .unwrap();
    }
    server
        .mount_script_json_for(
            "You are ALPHA-AGENT.",
            r#"[{"tool": "ListSkills", "args": {}}, {"text": "alpha finished"}]"#,
        )
        .await;
    server
        .mount_script_json_for(
            "You are BETA-AGENT.",
            r#"[{"tool": "ListSkills", "args": {}}, {"text": "beta finished"}]"#,
        )
        .await;

    env.insert_user_message("ask both agents").await;
    let call = |id: &str, agent: &str| koda_core::providers::ToolCall {
        id: id.to_string(),
        function_name: "InvokeAgent".to_string(),
        arguments: serde_json::json!({"agent_name": agent, "prompt": "go"}).to_string(),
        thought_signature: None,
    };
    let provider = MockProvider::new(vec![
        MockResponse::ToolCalls(vec![call("call_alpha", "alpha"), call("call_beta", "beta")]),
        MockResponse::Text("both done".into()),
    ]);
    let events = env.run_inference(&provider).await;

    let output_of = |id: &str| {
        events
            .iter()
            .find_map(|e| match e {
                EngineEvent::ToolCallResult {
                    id: call, output, ..
                } if call == id => Some(output.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no result for {id}: {events:#?}"))
    };
    let alpha = output_of("call_alpha");
    let beta = output_of("call_beta");
    assert!(
        alpha.contains("alpha finished") && !alpha.contains("beta"),
        "{alpha}"
    );
    assert!(
        beta.contains("beta finished") && !beta.contains("alpha"),
        "{beta}"
    );
    // Both scripts ran in full: a tool call and a reply each.
    assert_eq!(server.chat_messages().await.len(), 4);
}

/// A sub-agent isn't offered `SearchSessions` or `ReadSession`: other
/// sessions are reached through the main agent, whose tools the host gave
/// the way to them, and a tool that could only refuse would cost every
/// call of the sub-agent its definition.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agent_is_not_offered_the_tools_for_other_sessions() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    env.config.base_url = server.url();
    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("helper.json"),
        serde_json::json!({
            "name": "helper",
            "system_prompt": "You help.",
            "allowed_tools": [],
            "model": "stub"
        })
        .to_string(),
    )
    .unwrap();
    server.mount_script_json(r#"[{"text": "Done."}]"#).await;
    env.insert_user_message("delegate to helper").await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({"agent_name": "helper", "prompt": "help"}),
        ),
        MockResponse::Text("Helped.".into()),
    ]);
    env.run_inference(&provider).await;

    let requests = koda_test_utils::openai::chat_requests(&server).await;
    assert_eq!(requests.len(), 1, "the sub-agent's one call");
    let offered: Vec<&str> = requests[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect();
    assert!(offered.contains(&"Read"), "{offered:?}");
    for name in ["SearchSessions", "ReadSession"] {
        assert!(!offered.contains(&name), "{name} in {offered:?}");
        assert!(
            env.tool_defs().iter().any(|tool| tool.name == name),
            "the main agent is offered {name}"
        );
    }
}

/// With search through the shell on, an agent whose list names `Grep`,
/// `Glob` or `List` and not `Bash` is given them, and they run, as Claude
/// Code gives an agent the `Grep` and `Glob` its `tools` name: it has no
/// shell to search with. One that names `Bash` too searches with that, and
/// a call to `Grep` says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agent_without_bash_has_the_search_tools_its_list_names() {
    let _lock = ENV_MUTEX.lock().await;
    let cases: [(&[&str], &[&str], &str); 2] = [
        (&["Read", "Grep", "Glob"], &["Glob", "Grep", "Read"], "a.rs"),
        (
            &["Read", "Grep", "Bash"],
            &["Bash", "Read"],
            "search file contents with `grep` through `Bash`",
        ),
    ];
    for (listed, offered, answer) in cases {
        let mut env = Env::new().await;
        env.config.shell_search = true;
        let server = FakeLlmServer::spawn().await;
        env.config.base_url = server.url();
        std::fs::write(env.root.join("a.rs"), "fn needle() {}\n").unwrap();
        let agents_dir = env.root.join(".koda/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(
            agents_dir.join("finder.json"),
            serde_json::json!({
                "name": "finder",
                "system_prompt": "You find things.",
                "trust": "plan",
                "allowed_tools": listed,
                "model": "stub"
            })
            .to_string(),
        )
        .unwrap();
        server
            .mount_script_json(
                r#"[{"tool": "Grep", "args": {"pattern": "needle"}}, {"text": "Done."}]"#,
            )
            .await;
        env.insert_user_message("delegate to finder").await;
        let provider = MockProvider::new(vec![
            MockResponse::tool_call(
                "InvokeAgent",
                serde_json::json!({"agent_name": "finder", "prompt": "find needle"}),
            ),
            MockResponse::Text("Found.".into()),
        ]);
        env.run_inference(&provider).await;

        let requests = koda_test_utils::openai::chat_requests(&server).await;
        assert_eq!(requests.len(), 2, "{listed:?}: a Grep call and a reply");
        let mut names: Vec<&str> = requests[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["function"]["name"].as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, offered, "offered to an agent listing {listed:?}");
        let result = requests[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["role"] == "tool")
            .and_then(|message| message["content"].as_str())
            .unwrap();
        assert!(result.contains(answer), "{listed:?}: {result}");
    }
}
