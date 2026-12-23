//! E2E tests: skills, compaction, and file ownership.

use koda_core::providers::ToolCall;
use koda_core::{compact, engine::EngineEvent};
use koda_state::db::Role;
use koda_state::session_store::SessionStore;
use koda_test_utils::{Env, LlmProvider, MockProvider, MockResponse};
use std::sync::Arc;
use tokio::sync::RwLock;

// ── Skills ────────────────────────────────────────────────────

#[tokio::test]
async fn test_list_skills_returns_builtins() {
    let env = Env::new().await;
    env.insert_user_message("list skills").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call("ListSkills", serde_json::json!({})),
        MockResponse::Text("Here are the available skills.".into()),
    ]);
    let events = env.run_inference(&provider).await;

    let tool_result = events.iter().find_map(|e| {
        if let EngineEvent::ToolCallResult { output, name, .. } = e
            && name == "ListSkills"
        {
            return Some(output.clone());
        }
        None
    });
    assert!(tool_result.is_some(), "expected ListSkills result");
    let output = tool_result.unwrap();
    assert!(output.contains("code-review"));
    assert!(output.contains("security-audit"));
}

#[tokio::test]
async fn test_list_skills_with_search_query() {
    let env = Env::new().await;
    env.insert_user_message("find security skills").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call("ListSkills", serde_json::json!({"query": "security"})),
        MockResponse::Text("Found security skills.".into()),
    ]);
    let events = env.run_inference(&provider).await;

    let output = events
        .iter()
        .find_map(|e| {
            if let EngineEvent::ToolCallResult { output, name, .. } = e
                && name == "ListSkills"
            {
                return Some(output.clone());
            }
            None
        })
        .unwrap();
    assert!(output.contains("security-audit"));
    assert!(!output.contains("code-review"));
}

#[tokio::test]
async fn test_activate_skill_injects_content() {
    let env = Env::new().await;
    env.insert_user_message("review my code").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "ActivateSkill",
            serde_json::json!({"skill_name": "code-review"}),
        ),
        MockResponse::Text("Starting code review per the skill instructions.".into()),
    ]);
    let events = env.run_inference(&provider).await;

    let output = events
        .iter()
        .find_map(|e| {
            if let EngineEvent::ToolCallResult { output, name, .. } = e
                && name == "ActivateSkill"
            {
                return Some(output.clone());
            }
            None
        })
        .unwrap();
    assert!(output.contains("Skill 'code-review' activated"));
    assert!(output.contains("# Code Review"));
    assert!(output.contains("No findings."));
}

/// With search through the shell on, a skill that lists `Glob` and `List`
/// and not `Bash`, as the built-in `create-skill` does, searches through
/// `Bash` in Plan's read-only sandbox: it finds things and can't change the
/// project or stop a background process, in a session that may. The tools it does list work as before, in
/// the same batch too, and once the skill is over so does `Bash`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_skill_that_lists_search_tools_without_bash_searches_read_only() {
    if !koda_core::sandbox::is_available() {
        koda_sandbox::skip_test("no kernel sandbox to hold the command");
        return;
    }
    let mut env = Env::new().await;
    env.config.shell_search = true;
    env.tools.set_shell_search(true);
    std::fs::write(env.root.join("a.rs"), "fn needle() {}\n").unwrap();
    let server = env
        .tools
        .execute(
            "Bash",
            r#"{"command": "sleep 600", "background": true}"#,
            None,
            None,
        )
        .await;
    let pid = server
        .output
        .lines()
        .find_map(|line| line.trim().strip_prefix("PID:"))
        .unwrap_or_else(|| panic!("{server:?}"))
        .trim()
        .to_string();
    env.insert_user_message("make a skill").await;
    let call = |id: &str, name: &str, args: serde_json::Value| ToolCall {
        id: id.into(),
        function_name: name.into(),
        arguments: args.to_string(),
        thought_signature: None,
    };
    let bash = |id: &str, command: &str| call(id, "Bash", serde_json::json!({"command": command}));
    let activate = |id: &str, skill: &str| {
        call(
            id,
            "ActivateSkill",
            serde_json::json!({"skill_name": skill}),
        )
    };

    let provider = MockProvider::new(vec![
        MockResponse::ToolCalls(vec![activate("on", "create-skill")]),
        MockResponse::ToolCalls(vec![
            bash("search", "grep -rn needle ."),
            call(
                "write",
                "Write",
                serde_json::json!({"file_path": "written.txt", "content": "x"}),
            ),
            bash("change", "touch changed.txt"),
        ]),
        MockResponse::ToolCalls(vec![call(
            "outside",
            "Bash",
            serde_json::json!({
                "command": "touch outside.txt", "outside_sandbox": true, "reason": "test"
            }),
        )]),
        MockResponse::ToolCalls(vec![bash("stop", &format!("kill {pid}"))]),
        MockResponse::ToolCalls(vec![bash("check", &format!("kill -0 {pid}"))]),
        MockResponse::ToolCalls(vec![call("no-command", "Bash", serde_json::json!({}))]),
        MockResponse::ToolCalls(vec![call("cmd", "Bash", serde_json::json!({"cmd": "ls"}))]),
        MockResponse::ToolCalls(vec![activate("off", "simplify")]),
        MockResponse::ToolCalls(vec![bash("after", "touch after.txt")]),
        MockResponse::Text("Done.".into()),
    ]);
    let events = env.run_inference(&provider).await;
    let result = |wanted: &str| {
        events
            .iter()
            .find_map(|e| match e {
                EngineEvent::ToolCallResult { id, output, .. } if id == wanted => {
                    Some(output.clone())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("no result for {wanted}: {events:?}"))
    };

    let search = result("search");
    assert!(search.contains("a.rs:1:fn needle"), "{search}");
    let on = result("on");
    assert!(
        on.contains("only use these tools: Read, Write, AskUser, Bash (read-only"),
        "{on}"
    );
    assert!(env.root.join("written.txt").exists(), "{}", result("write"));
    assert!(!env.root.join("changed.txt").exists(), "Bash wrote");
    let change = result("change");
    assert!(change.contains("sandbox_violations"), "{change}");
    let outside = result("outside");
    assert!(outside.contains("only reads"), "{outside}");
    assert!(!env.root.join("outside.txt").exists());
    let stop = result("stop");
    assert!(stop.contains("only reads"), "{stop}");
    // Checking on it stops nothing, and finds it still running.
    let check = result("check");
    assert!(check.contains("running"), "{check}");
    let cmd = result("cmd");
    assert!(
        !cmd.contains("plan mode"),
        "the session isn't in Plan: {cmd}"
    );
    let no_command = result("no-command");
    assert!(no_command.contains("Validation error"), "{no_command}");
    assert!(env.root.join("after.txt").exists(), "{}", result("after"));
}

#[tokio::test]
async fn test_activate_skill_not_found() {
    let env = Env::new().await;
    env.insert_user_message("use nonexistent skill").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "ActivateSkill",
            serde_json::json!({"skill_name": "nonexistent"}),
        ),
        MockResponse::Text("That skill doesn't exist.".into()),
    ]);
    let events = env.run_inference(&provider).await;

    let output = events
        .iter()
        .find_map(|e| {
            if let EngineEvent::ToolCallResult { output, name, .. } = e
                && name == "ActivateSkill"
            {
                return Some(output.clone());
            }
            None
        })
        .unwrap();
    assert!(output.contains("not found"));
    assert!(output.contains("code-review"));
}

#[tokio::test]
async fn test_activate_skill_missing_parameter() {
    let env = Env::new().await;
    env.insert_user_message("activate skill").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call("ActivateSkill", serde_json::json!({})),
        MockResponse::Text("Missing parameter.".into()),
    ]);
    let events = env.run_inference(&provider).await;

    let output = events
        .iter()
        .find_map(|e| {
            if let EngineEvent::ToolCallResult { output, name, .. } = e
                && name == "ActivateSkill"
            {
                return Some(output.clone());
            }
            None
        })
        .unwrap();
    assert!(output.contains("Missing"));
}

// ── Compaction ────────────────────────────────────────────────

#[tokio::test]
async fn test_compact_session_summarizes_and_reduces_messages() {
    let env = Env::new().await;

    for i in 0..10 {
        env.db
            .insert_message(
                &env.session_id,
                &Role::User,
                Some(&format!("User message {i} about implementing feature X")),
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let mid = env
            .db
            .insert_message(
                &env.session_id,
                &Role::Assistant,
                Some(&format!(
                    "Assistant response {i}: I've made the changes to file_{i}.rs"
                )),
                None,
                None,
                None,
            )
            .await
            .unwrap();
        env.db.mark_message_complete(mid).await.unwrap();
    }

    let before = env.db.load_context(&env.session_id).await.unwrap();
    assert_eq!(before.len(), 20);

    let provider: Arc<RwLock<Box<dyn LlmProvider>>> =
        Arc::new(RwLock::new(Box::new(MockProvider::new(vec![
            MockResponse::Text("Summary: User implemented feature X across 10 files.".into()),
        ]))));

    let result = compact::compact_session(
        &env.db,
        &env.session_id,
        100_000,
        &env.config.model_settings,
        &provider,
    )
    .await
    .unwrap();

    let compact_result = result.unwrap();
    assert!(compact_result.deleted > 0);
    assert!(compact_result.summary_tokens > 0);

    let after = env.db.load_context(&env.session_id).await.unwrap();
    assert!(after.len() < before.len());

    let has_summary = after.iter().any(|m| {
        m.content
            .as_deref()
            .unwrap_or("")
            .contains("Compacted conversation summary")
    });
    assert!(has_summary);
}

#[tokio::test]
async fn test_compact_skips_short_conversation() {
    use koda_core::compact::CompactSkip;

    let env = Env::new().await;
    env.insert_user_message("hello").await;
    let mid = env
        .db
        .insert_message(
            &env.session_id,
            &Role::Assistant,
            Some("hi"),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    env.db.mark_message_complete(mid).await.unwrap();

    let provider: Arc<RwLock<Box<dyn LlmProvider>>> =
        Arc::new(RwLock::new(Box::new(MockProvider::new(vec![]))));

    let result = compact::compact_session(
        &env.db,
        &env.session_id,
        100_000,
        &env.config.model_settings,
        &provider,
    )
    .await
    .unwrap();

    assert!(matches!(result, Err(CompactSkip::TooShort(2))));
}
