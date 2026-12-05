//! A sub-agent that runs its parent's model gets the context window the
//! parent's provider reported, as a Codex sub-agent shares its parent's
//! model info. It used to keep the window Koda's table guesses from the
//! model's name: 32,000 for any Qwen model, against the 262,144 LM Studio
//! reported for Qwen3.8 Flash-Next, so the agent compacted every few steps
//! (found in the 0.8.9 manual tests).
//!
//! Run with:
//!   cargo test -p koda-core --test all e2e_sub_agent_window

use koda_core::engine::EngineEvent;
use koda_test_utils::network::FakeLlmServer;
use koda_test_utils::{ENV_MUTEX, Env, MockProvider, MockResponse};

/// The window LM Studio reported for the parent's model.
const REPORTED: usize = 262_144;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agent_on_the_parents_model_has_the_parents_window() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::builder().build().await;
    let server = FakeLlmServer::spawn().await;
    // The parent runs a Qwen model whose window its provider reported;
    // Koda's table would say 32,000 for the name.
    env.config.base_url = server.url();
    env.config.model = "qwen3.8-flash-next".to_string();
    env.config.model_settings.model = env.config.model.clone();
    env.config.max_context_tokens = REPORTED;
    env.config.model_settings.max_context_tokens = REPORTED;
    // An agent that names no model or provider: it runs the parent's.
    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("reader.json"),
        serde_json::json!({
            "name": "reader",
            "system_prompt": "You read.",
            "allowed_tools": [],
            "trust": "plan"
        })
        .to_string(),
    )
    .unwrap();
    server
        .mount_script_json(&serde_json::json!([{ "text": "Read it all." }]).to_string())
        .await;

    // A task of about 50,000 tokens: over a 32,000 window, which the
    // pre-flight check refuses before the agent's first call, and well
    // inside the reported one.
    let task = "Summarise this. ".repeat(12_500);
    env.insert_user_message("hand the long task to the reader agent")
        .await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({
                "agent_name": "reader",
                "prompt": task,
                "background": false,
            }),
        ),
        MockResponse::Text("The reader is done.".into()),
    ]);
    let events = env.run_inference(&provider).await;

    let output = events
        .iter()
        .find_map(|e| match e {
            EngineEvent::ToolCallResult { name, output, .. } if name == "InvokeAgent" => {
                Some(output.clone())
            }
            _ => None,
        })
        .expect("InvokeAgent must produce a result");
    assert!(
        output.contains("Read it all."),
        "the agent ran on the reported window: {output}"
    );
    // It asked its model once, with the whole task.
    let asked = server.received_requests().await;
    assert_eq!(asked.len(), 1, "one call, no compaction");
    assert!(String::from_utf8_lossy(&asked[0].body).contains("Summarise this. Summarise this."));
}
