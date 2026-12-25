//! Integration tests for file tools.
//!
//! Tests path safety, file CRUD, and directory listing.

use koda_core::engine::EngineEvent;
use koda_core::providers::ToolCall;
use koda_core::tools::FileReadCache;
use koda_core::tools::file_tools;
use koda_core::tools::safe_resolve_path;
use koda_sandbox::fs::LocalFileSystem;
use koda_test_utils::{Env, MockProvider, MockResponse};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

/// Convenience: fresh empty read cache for tests that don't need pre-seeded state.
fn empty_cache() -> FileReadCache {
    Arc::new(Mutex::new(HashMap::new()))
}

fn fs() -> LocalFileSystem {
    LocalFileSystem::new()
}

#[test]
fn test_traversal_attack_via_dotdot() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    assert!(safe_resolve_path(root, "../../../etc/passwd").is_err());
    assert!(safe_resolve_path(root, "src/../../../etc/shadow").is_err());
    assert!(safe_resolve_path(root, "/etc/hosts").is_err());
}

#[tokio::test]
async fn test_edit_file_replacement() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(
        tmp.path().join("example.rs"),
        "fn main() {\n    println!(\"old\");\n}\n",
    )
    .unwrap();
    let args = json!({
        "path": "example.rs",
        "old_str": "\"old\"", "new_str": "\"new\""
    });
    file_tools::edit_file(tmp.path(), &args, &empty_cache(), &fs())
        .await
        .unwrap();
    let result = std::fs::read_to_string(tmp.path().join("example.rs")).unwrap();
    assert!(result.contains("\"new\""));
    assert!(!result.contains("\"old\""));
}

#[tokio::test]
async fn test_edit_file_delete_snippet() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(
        tmp.path().join("with_comment.rs"),
        "// TODO: remove this\nfn main() {}\n",
    )
    .unwrap();
    let args = json!({
        "path": "with_comment.rs",
        "old_str": "// TODO: remove this\n", "new_str": ""
    });
    file_tools::edit_file(tmp.path(), &args, &empty_cache(), &fs())
        .await
        .unwrap();
    let result = std::fs::read_to_string(tmp.path().join("with_comment.rs")).unwrap();
    assert!(!result.contains("TODO"));
    assert!(result.contains("fn main"));
}

#[tokio::test]
async fn test_edit_replace_all_replaces_every_occurrence() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(
        tmp.path().join("vars.rs"),
        "let foo = 1;\nlet foo = 2;\nlet foo = 3;\n",
    )
    .unwrap();
    let args = json!({
        "path": "vars.rs",
        "old_str": "foo", "new_str": "bar", "replace_all": true
    });
    let result = file_tools::edit_file(tmp.path(), &args, &empty_cache(), &fs())
        .await
        .unwrap();
    let content = std::fs::read_to_string(tmp.path().join("vars.rs")).unwrap();
    assert!(
        !content.contains("foo"),
        "all occurrences should be replaced"
    );
    assert_eq!(content.matches("bar").count(), 3);
    assert!(result.contains("3 occurrences replaced"), "{result}");
}

#[tokio::test]
/// Multi-match without replace_all must error with line numbers, not silently
/// replace the first occurrence (changed in #814).
async fn test_edit_without_replace_all_errors_on_multi_match() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("vars.rs"), "let foo = 1;\nlet foo = 2;\n").unwrap();
    let args = json!({
        "path": "vars.rs",
        "old_str": "foo", "new_str": "bar"
    });
    let err = file_tools::edit_file(tmp.path(), &args, &empty_cache(), &fs())
        .await
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("matches 2 times"), "expected count: {msg}");
    assert!(msg.contains("lines"), "expected line numbers: {msg}");
    // File must be untouched
    let content = std::fs::read_to_string(tmp.path().join("vars.rs")).unwrap();
    assert_eq!(content, "let foo = 1;\nlet foo = 2;\n");
}

#[tokio::test]
async fn test_edit_replace_all_single_occurrence_no_count_label() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("one.rs"), "let x = old;\n").unwrap();
    let args = json!({
        "path": "one.rs",
        "old_str": "old", "new_str": "new", "replace_all": true
    });
    let result = file_tools::edit_file(tmp.path(), &args, &empty_cache(), &fs())
        .await
        .unwrap();
    let content = std::fs::read_to_string(tmp.path().join("one.rs")).unwrap();
    assert!(content.contains("new"));
    // Single occurrence: no "(N occurrences replaced)" label needed
    assert!(!result.contains("occurrences replaced"), "{result}");
}

/// #2193: `Read` refuses another tool's `offset` and `limit`, and the model
/// reads which names it takes. It ignored them and returned the file from its
/// first line. Anthropic's calls run while the reply streams, past the check
/// that the others get.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_refuses_offset_and_limit() {
    let cases = [
        (json!({"file_path": "a.txt", "offset": 2}), Err("offset")),
        (json!({"file_path": "a.txt", "limit": 1}), Err("limit")),
        (
            json!({"file_path": "a.txt", "start_line": 2, "num_lines": 1}),
            Ok("     2\ttwo"),
        ),
        (
            json!({"path": "a.txt", "start_line": 3}),
            Ok("     3\tthree"),
        ),
        (
            json!({"file_path": "a.txt", "num_lines": 1}),
            Ok("     1\tone"),
        ),
        // No value: as if it weren't there.
        (
            json!({"file_path": "a.txt", "start_line": 3, "limit": null}),
            Ok("     3\tthree"),
        ),
    ];
    let routes: [fn(Vec<ToolCall>) -> MockResponse; 2] =
        [MockResponse::ToolCalls, MockResponse::ToolCallsEager];
    for reply in routes {
        for (args, expected) in &cases {
            let env = Env::new().await;
            std::fs::write(env.root.join("a.txt"), "one\ntwo\nthree\n").unwrap();
            env.insert_user_message("go").await;
            let read = ToolCall {
                id: "read".into(),
                function_name: "Read".into(),
                arguments: args.to_string(),
                thought_signature: None,
            };
            let provider =
                MockProvider::new(vec![reply(vec![read]), MockResponse::Text("Done.".into())]);
            let events = env.run_inference(&provider).await;
            let output = events
                .iter()
                .find_map(|event| match event {
                    EngineEvent::ToolCallResult { output, .. } => Some(output.as_str()),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("no result for {args}: {events:?}"));
            match expected {
                Ok(start) => assert!(output.starts_with(start), "{args}: {output}"),
                Err(wrong) => {
                    let why = format!("Unknown argument '{wrong}' for Read");
                    assert!(output.contains(&why), "{args}: {output}");
                    assert!(output.contains("start_line"), "{args}: {output}");
                    assert!(output.contains("num_lines"), "{args}: {output}");
                }
            }
        }
    }
}
