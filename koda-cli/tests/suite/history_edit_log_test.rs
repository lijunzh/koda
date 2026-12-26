//! A tool result hidden from the model must show in the log.
//!
//! `load_context` drops rows the model never sees, and nothing else records
//! that. Repeated call ids hid all but the newest result from Gemini for a
//! whole run, unseen until a log line was added (#1454). Koda now gives a call
//! that repeats an id one of its own, so the thread here is one from before.

use koda_state::db::Database;
use koda_state::thread_store::{Role, ThreadStore};
use koda_test_utils::log::{log_line, read_log};
use koda_test_utils::network::{FakeLlmServer, ResponseTemplate};
use koda_test_utils::openai::sse;
use serde_json::json;
use std::time::Duration;

const FINAL_TEXT: &str = "All done.";

fn koda_bin() -> String {
    env!("CARGO_BIN_EXE_koda").to_string()
}

fn final_text() -> ResponseTemplate {
    sse(&[
        json!({"choices": [{"delta": {"content": FINAL_TEXT}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ])
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_tool_result_is_logged_as_a_warning() {
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", |_| final_text())
        .await;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let db = Database::init(&tmp.path().join("koda")).await.unwrap();
    let thread = db.create_thread("default", &root).await.unwrap();
    let call = json!([{"id": "call_repeated", "function_name": "Read", "arguments": "{}"}]);
    let insert =
        async |role: Role, content: Option<&str>, calls: Option<&str>, id: Option<&str>| {
            let row = db
                .insert_message(&thread, &role, content, calls, id, None)
                .await;
            db.mark_message_complete(row.unwrap()).await.unwrap();
        };
    insert(Role::User, Some("Read the files"), None, None).await;
    for text in ["first file", "second file"] {
        insert(Role::Assistant, None, Some(&call.to_string()), None).await;
        insert(Role::Tool, Some(text), None, Some("call_repeated")).await;
    }
    insert(Role::Assistant, Some(FINAL_TEXT), None, None).await;
    drop(db);
    let child = tokio::process::Command::new(koda_bin())
        .args(["exec", "resume", &thread, "And now?"])
        .args(["--provider", "lmstudio", "--model", "stub"])
        .args(["--base-url", &server.url()])
        .args(["--max-context-tokens", "100000"])
        .arg("--project-root")
        .arg(tmp.path())
        .env("XDG_CONFIG_HOME", tmp.path())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(120), child)
        .await
        .expect("koda hung")
        .expect("failed to run koda");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let log = read_log(tmp.path());
    let line = log_line(
        &log,
        "history edited",
        &[
            r#"pass="dedupe_tool_results_by_call_id""#,
            "rows=1",
            "tool_rows=1",
            "chars=",
            "ids=",
        ],
    );
    assert!(line.contains("WARN"), "a lost result is a warning: {line}");
}
