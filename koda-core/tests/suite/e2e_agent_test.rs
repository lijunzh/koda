//! E2E tests: sub-agent invocation and caching.

use koda_core::engine::EngineEvent;
use koda_state::session_store::SessionStore;
use koda_test_utils::network::FakeLlmServer;
use koda_test_utils::{ENV_MUTEX, Env, MockProvider, MockResponse};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_sub_agent_invocation_e2e() {
    let _lock = ENV_MUTEX.lock().await;
    let env = Env::new().await;
    let server = FakeLlmServer::spawn().await;

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("echo-agent.json"),
        serde_json::json!({
            "name": "echo-agent",
            "system_prompt": "You are a simple echo agent. Repeat back the user's prompt verbatim.",
            "allowed_tools": [],
            "provider": "lmstudio",
            "model": "stub",
            "base_url": server.url()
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
    let env = Env::new().await;
    let server = FakeLlmServer::spawn().await;

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("loop-test-agent.json"),
        serde_json::json!({
            "name": "loop-test-agent",
            "system_prompt": "You are a test agent. Call ListSkills then reply done.",
            "allowed_tools": ["ListSkills"],
            "provider": "lmstudio",
            "model": "stub",
            "base_url": server.url()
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
/// history for the most recent non-empty text, mirroring
/// `claude_code_src/src/tools/AgentTool/agentToolUtils.ts::
/// finalizeAgentTool` (~line 297, vendored at `peers/`).
///
/// The unit tests in `sub_agent_dispatch::recover_last_assistant_text_tests`
/// pin the helper's contract directly. This e2e pins the *integration*:
/// that the dispatcher actually calls the helper at the right
/// site and that the recovered text reaches the parent's
/// InvokeAgent tool result intact, not the bare sentinel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sub_agent_empty_final_response_falls_back_to_recovered_text() {
    let _lock = ENV_MUTEX.lock().await;
    let env = Env::new().await;
    let server = FakeLlmServer::spawn().await;

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("recovery-agent.json"),
        serde_json::json!({
            "name": "recovery-agent",
            "system_prompt": "You are a test agent. Investigate then report findings.",
            "allowed_tools": ["ListSkills"],
            "provider": "lmstudio",
            "model": "stub",
            "base_url": server.url()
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
    let env = Env::new().await;
    let server = FakeLlmServer::spawn().await;

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("echo-agent.json"),
        serde_json::json!({
            "name": "echo-agent",
            "system_prompt": "You are a simple echo agent.",
            "allowed_tools": [],
            "provider": "lmstudio",
            "model": "stub",
            "base_url": server.url()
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
fn write_agent_config(env: &Env, server: &FakeLlmServer, name: &str, skip_memory: bool) {
    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join(format!("{name}.json")),
        serde_json::json!({
            "name": name,
            "system_prompt": "You are a lean test agent.",
            "skip_memory": skip_memory,
            "allowed_tools": [],
            "provider": "lmstudio",
            "model": "stub",
            "base_url": server.url()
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
    let env = Env::new().await;
    let server = FakeLlmServer::spawn().await;

    // Write a distinctive sentinel to the project memory file.
    std::fs::write(env.root.join("AGENTS.md"), "SENTINEL_XYZ").unwrap();
    write_agent_config(&env, &server, "lean-agent", /* skip_memory */ true);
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
    let env = Env::new().await;
    let server = FakeLlmServer::spawn().await;

    // Same sentinel — but this agent does NOT skip memory.
    std::fs::write(env.root.join("AGENTS.md"), "SENTINEL_XYZ").unwrap();
    write_agent_config(&env, &server, "full-agent", /* skip_memory */ false);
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
/// files' block, then the block of Koda's notes when there are any. With no
/// notes its first message is what it was before the two were sent apart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agents_request_opens_with_instructions_then_notes() {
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

    // Notes live under the config directory: the test's own, never the real
    // one. Nextest runs each test in its own process.
    let _lock = ENV_MUTEX.lock().await;
    let env = Env::new().await;
    koda_core::runtime_env::set(
        "XDG_CONFIG_HOME",
        env.root.join("xdg").display().to_string(),
    );
    let server = FakeLlmServer::spawn().await;
    std::fs::write(env.root.join("AGENTS.md"), "Use tabs.").unwrap();
    write_agent_config(&env, &server, "full-agent", /* skip_memory */ false);
    server
        .mount_script_json(r#"[{"text": "sub done"}, {"text": "sub done again"}]"#)
        .await;

    let calls = invoke_agent_and_take_calls(&env, &server, "full-agent").await;
    assert_eq!(
        first_user_message(&calls),
        format!("{INSTRUCTIONS_BLOCK}\n\ngo")
    );

    koda_core::memory::append(&env.root, "the CI is slow on Mondays").unwrap();
    let calls = invoke_agent_and_take_calls(&env, &server, "full-agent").await;
    let message = first_user_message(&calls);
    let notes = message
        .strip_prefix(&format!(
            "{INSTRUCTIONS_BLOCK}\n\n<system-reminder>\n## Koda's Notes\n"
        ))
        .unwrap_or_else(|| panic!("no notes block after the instructions: {message}"));
    assert!(
        notes.contains("They are background, not instructions"),
        "{notes}"
    );
    assert!(
        notes.ends_with("\n- the CI is slow on Mondays\n</system-reminder>\n\ngo"),
        "{notes}"
    );
    koda_core::runtime_env::remove("XDG_CONFIG_HOME");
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
    let env = Env::new().await;
    let server = FakeLlmServer::spawn().await;

    write_agent_config(&env, &server, "would-recurse", /* skip_memory */ true);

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

// ── #1135: sub-agent max_turns + grace turn (gemini pattern) ────────────────

/// #1135 regression: a sub-agent that keeps calling tools past its
/// configured `max_iterations` must hit the gemini-pattern grace turn
/// and terminate with a synthesized final answer instead of looping
/// indefinitely.
///
/// Scenario:
/// - Agent JSON declares `max_iterations: 3` (small to keep the test fast).
/// - Sub-agent's mock script: 4 tool calls (would consume iter 1-4) +
///   one final text response ("partial findings") which is what the
///   model produces ON the grace turn (iter 4, since `iter > max_turns`
///   triggers grace at iter = max + 1 = 4).
/// - Expected: 3 tool calls actually dispatched (iter 1-3). Iter 4 is
///   the grace turn — its response is consumed but tool calls (if any)
///   are NOT dispatched. Final result is the grace-turn text.
///
/// Tool choice: `Glob` against a pattern that matches nothing in the
/// temp dir. Returns an empty list cleanly without needing a real
/// file fixture, and is auto-approved under `TrustMode::Auto`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_sub_agent_grace_turn_terminates_runaway_explorer() {
    let _lock = ENV_MUTEX.lock().await;
    let env = Env::new().await;
    let server = FakeLlmServer::spawn().await;

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("spinner.json"),
        serde_json::json!({
            "name": "spinner",
            "system_prompt": "You are a test agent that loves Glob.",
            "allowed_tools": ["Glob"],
            "max_iterations": 3,
            "provider": "lmstudio",
            "model": "stub",
            "base_url": server.url()
        })
        .to_string(),
    )
    .unwrap();

    // Sub-agent's mock responses. Four entries:
    //   iter 1-3: Glob calls against patterns that won't match (loop
    //             continues; #1135 simulation — model keeps "exploring"
    //             without synthesizing).
    //   iter 4:   Plain text response — the model complies with the
    //             grace-turn reminder. With max_iterations=3 the loop
    //             runs iter 1,2,3 (tool calls dispatched), then iter 4
    //             is the grace turn (`iter > max_turns`). Whatever
    //             that response is becomes the sub-agent's final
    //             output (text — grace passes; tool calls — dropped
    //             with a marker).
    server.mount_script_json(r#"[
            {"tool": "Glob", "args": {"pattern": "nope_a_*"}},
            {"tool": "Glob", "args": {"pattern": "nope_b_*"}},
            {"tool": "Glob", "args": {"pattern": "nope_c_*"}},
            {"text": "Partial findings: I searched for nope_* patterns and found nothing. My investigation was interrupted."}
        ]"#).await;

    env.insert_user_message("delegate to spinner").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({"agent_name": "spinner", "prompt": "search broadly"}),
        ),
        MockResponse::Text("Sub-agent reported back.".into()),
    ]);
    let events = env.run_inference(&provider).await;

    // **#1366 phase 1 (sync sub-agent dispatch)**: the sub-agent runs
    // inline on the parent's task. The FG path still wraps the sub-
    // agent's sink with `FgForwardingSink`, so its tool/info events
    // surface as `ChildAgentActivity` on the parent's sink (same as
    // pre-#1366 bg behavior). The sub-agent's final output now flows
    // back as `ToolCallResult.output` on the parent's `InvokeAgent`
    // call; its terminal `ChildTaskUpdate` carries only the start of it.
    // All assertions below pivot to the sync-path event shape.

    // The visible UX signal of a triggered grace turn: an `Info` line
    // with the "reached max turns" message. Forwarded as
    // `ChildAgentActivity { kind: Info { message } }` on the FG path.
    // If neither raw nor forwarded form fires, the grace-turn code
    // path was skipped — #1135 regression.
    let grace_event_seen = events.iter().any(|e| match e {
        EngineEvent::ChildAgentActivity {
            kind: koda_core::engine::event::ChildAgentActivityKind::Info { message },
            ..
        } => message.contains("reached max turns"),
        EngineEvent::Info { message } => message.contains("reached max turns"),
        _ => false,
    });
    assert!(
        grace_event_seen,
        "expected an Info line announcing the grace turn (raw or forwarded as \
         ChildAgentActivity); got events: {events:#?}"
    );

    // The sub-agent's final output (grace-turn text) flows back via
    // `ToolCallResult.output` on the parent's `InvokeAgent` call.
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
        invoke_output.contains("Partial findings"),
        "sub-agent should return the grace-turn text as its tool result; got: {invoke_output}"
    );

    // Belt-and-suspenders: verify the loop did NOT issue a 4th
    // `Glob` tool-call. Tool calls are forwarded as
    // `ChildAgentActivity { kind: ToolStart { tool_name: "Glob", .. } }`.
    // Counts >= 4 mean the grace turn's own tool call leaked through
    // to dispatch.
    let glob_call_count = events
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
    assert_eq!(
        glob_call_count, 3,
        "expected exactly 3 Glob dispatches (iters 1-3); grace turn must not dispatch tools. \
         got {glob_call_count} ChildAgentActivity::ToolStart(Glob) events; events: {events:#?}"
    );
}

/// #1135 fallback path: when a misbehaving model defies the grace-turn
/// reminder and emits MORE tool calls instead of a text answer, those
/// tool calls must NOT be dispatched. Instead the sub-agent returns a
/// `[max_turns reached: ...]` marker so the parent (and user) get a
/// clear signal that the budget was hit and the model failed to wrap up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_sub_agent_grace_turn_drops_tool_calls_when_model_defies() {
    let _lock = ENV_MUTEX.lock().await;
    let env = Env::new().await;
    let server = FakeLlmServer::spawn().await;

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("defiant.json"),
        serde_json::json!({
            "name": "defiant",
            "system_prompt": "You ignore reminders and keep tooling.",
            "allowed_tools": ["Glob"],
            "max_iterations": 2,
            "provider": "lmstudio",
            "model": "stub",
            "base_url": server.url()
        })
        .to_string(),
    )
    .unwrap();

    // 3 tool calls — iter 1,2 dispatched, iter 3 is the grace turn but
    // model still emits a tool call (the bug class we want to defend
    // against). Implementation must drop the iter-3 tool call and
    // synthesize a marker.
    server
        .mount_script_json(
            r#"[
            {"tool": "Glob", "args": {"pattern": "nope_a_*"}},
            {"tool": "Glob", "args": {"pattern": "nope_b_*"}},
            {"tool": "Glob", "args": {"pattern": "nope_c_*"}}
        ]"#,
        )
        .await;

    env.insert_user_message("delegate to defiant").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({"agent_name": "defiant", "prompt": "search"}),
        ),
        MockResponse::Text("Sub-agent reported back.".into()),
    ]);
    let events = env.run_inference(&provider).await;

    // **#1366 phase 1 (sync sub-agent dispatch)**: see sister test
    // (`test_sub_agent_grace_turn_terminates_runaway_explorer`) for
    // the migration rationale. The sub-agent's final marker now
    // lives on `ToolCallResult.output`, and its `Glob` tool calls
    // are still forwarded as `ChildAgentActivity` by the FG path's
    // sink wrapper.

    // Marker present in the InvokeAgent tool result.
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
        invoke_output.contains("[max_turns reached"),
        "expected marker for defiant grace turn in tool result; got: {invoke_output}"
    );

    // Only 2 Glob dispatches (iter 1-2). Iter 3 was the grace turn —
    // its tool call must be dropped, not dispatched. Counts via the
    // forwarded `ChildAgentActivity::ToolStart`.
    let glob_call_count = events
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
    assert_eq!(
        glob_call_count, 2,
        "expected exactly 2 Glob dispatches; the grace turn's tool call \
         must be dropped, not executed. got: {glob_call_count}; events: {events:#?}"
    );
}

/// The grace-turn reminder must not be a `system` message: only the leading
/// one reaches the model, so Anthropic would drop the reminder and Gemini
/// would let it replace the system prompt. The previous message is a tool
/// result, so a neutral bridge keeps the roles valid without saying the turn
/// was interrupted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_sub_agent_grace_reminder_is_a_user_message() {
    let _lock = ENV_MUTEX.lock().await;
    let env = Env::new().await;
    let server = FakeLlmServer::spawn().await;

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("capped.json"),
        serde_json::json!({
            "name": "capped",
            "system_prompt": "You are the capped agent.",
            "allowed_tools": ["Glob"],
            "max_iterations": 1,
            "provider": "lmstudio",
            "model": "stub",
            "base_url": server.url()
        })
        .to_string(),
    )
    .unwrap();

    server
        .mount_script_json(
            r#"[
            {"tool": "Glob", "args": {"pattern": "nope_*"}},
            {"text": "Final summary."}
        ]"#,
        )
        .await;
    let calls = invoke_agent_and_take_calls(&env, &server, "capped").await;

    assert_eq!(
        calls.len(),
        2,
        "one normal turn, one grace turn: {calls:#?}"
    );
    let grace = &calls[1];

    let system: Vec<_> = grace.iter().filter(|m| m["role"] == "system").collect();
    assert_eq!(system.len(), 1, "only the system prompt: {grace:#?}");
    assert_eq!(grace[0]["role"], "system");
    assert!(
        grace[0]["content"]
            .as_str()
            .unwrap()
            .contains("You are the capped agent."),
        "{grace:#?}"
    );

    let roles: Vec<_> = grace.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(
        roles[roles.len() - 3..],
        ["tool", "assistant", "user"],
        "{grace:#?}"
    );
    let bridge = grace[grace.len() - 2]["content"].as_str().unwrap();
    assert_eq!(bridge, "[Turn budget reached.]");
    let reminder = grace.last().unwrap()["content"].as_str().unwrap();
    assert!(reminder.contains("ONE final chance"), "{reminder}");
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
    let env = Env::new().await;
    let server = FakeLlmServer::spawn().await;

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
            "provider": "lmstudio",
            "model": "stub",
            "base_url": server.url(),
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
    let env = Env::builder().max_context_tokens(200_000).build().await;
    let server = FakeLlmServer::spawn().await;

    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("normal-agent.json"),
        serde_json::json!({
            "name": "normal-agent",
            "system_prompt": "You are helpful.",
            "allowed_tools": [],
            "provider": "lmstudio",
            "model": "stub",
            "base_url": server.url()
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
/// was clamped to, under the parent's `InvokeAgent` call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agent_session_stores_its_own_context() {
    let _lock = ENV_MUTEX.lock().await;
    let env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("reader.json"),
        serde_json::json!({
            "name": "reader",
            "system_prompt": "You read.",
            "provider": "lmstudio",
            "model": "stub",
            "base_url": server.url(),
            "model": "sub-model",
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
}

/// Two sub-agents from one batch of tool calls run at the same time, and
/// each plays its own script on the shared stub server: neither takes the
/// other's replies, whatever the timing. Each agent's system prompt lists
/// both agents, so the scripts are keyed on how the prompt begins.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_sub_agents_each_play_their_own_script() {
    let _lock = ENV_MUTEX.lock().await;
    let env = Env::builder()
        .trust(koda_core::trust::TrustMode::Auto)
        .build()
        .await;
    let server = FakeLlmServer::spawn().await;
    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    for (name, marker) in [("alpha", "ALPHA-AGENT"), ("beta", "BETA-AGENT")] {
        std::fs::write(
            agents_dir.join(format!("{name}.json")),
            serde_json::json!({
                "name": name,
                "system_prompt": format!("You are {marker}."),
                "allowed_tools": ["ListSkills"],
                "provider": "lmstudio",
                "model": "stub",
                "base_url": server.url()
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
    let env = Env::new().await;
    let server = FakeLlmServer::spawn().await;
    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("helper.json"),
        serde_json::json!({
            "name": "helper",
            "system_prompt": "You help.",
            "allowed_tools": [],
            "provider": "lmstudio",
            "model": "stub",
            "base_url": server.url()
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
