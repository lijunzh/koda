//! A command in the sandbox finds no API key the user exported before
//! starting Koda in what it can read of Koda's own process, which on macOS
//! the sandbox can't prevent. `koda-sandbox`'s `env_scrub` test covers what a
//! command is given.
//!
//! Runs the `koda` binary headless against a local model stub, whose first
//! reply has `Bash` run this test binary again as the command that looks
//! ([`look`]). No API key, no model.
#![cfg(target_os = "macos")]

use koda_test_utils::network::FakeLlmServer;
use koda_test_utils::openai::sse;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// The exported key. The command is given only its second half, so that no
/// command line holds the whole.
const KEY_START: &str = "sk-exported-";
const KEY_END: &str = "keys-test-5b1f";

/// What `Bash` answered in `mode`, with the key exported to Koda.
async fn looked(mode: &str) -> String {
    let server = FakeLlmServer::spawn().await;
    let command = format!(
        "KODA_PID=$PPID LOOK_FOR={KEY_END} '{}' --exact suite::exported_keys_test::look --ignored --nocapture",
        std::env::current_exe().unwrap().display()
    );
    let turns = Arc::new(AtomicUsize::new(0));
    server
        .mount_fn("POST", r".*/chat/completions$", move |_| {
            if turns.fetch_add(1, Ordering::SeqCst) == 0 {
                sse(&[
                    json!({"choices": [{"delta": {"tool_calls": [{
                        "index": 0, "id": "call_0", "type": "function",
                        "function": {
                            "name": "Bash",
                            "arguments": json!({"command": command}).to_string(),
                        },
                    }]}}]}),
                    json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
                ])
            } else {
                sse(&[
                    json!({"choices": [{"delta": {"content": "Done."}}]}),
                    json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
                ])
            }
        })
        .await;

    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let output = tokio::time::timeout(
        Duration::from_secs(45),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_koda"))
            .args(["exec", "look", "--mode", mode])
            .args(["--provider", "lmstudio", "--model", "stub"])
            .args(["--base-url", &server.url()])
            .arg("--project-root")
            .arg(&project)
            .env("XDG_CONFIG_HOME", tmp.path())
            .env("OPENAI_API_KEY", format!("{KEY_START}{KEY_END}"))
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("koda hung")
    .expect("failed to run koda");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let requests = server.received_requests().await;
    let answer = requests
        .iter()
        .filter_map(|r| serde_json::from_slice::<Value>(&r.body).ok())
        .flat_map(|body| body["messages"].as_array().cloned().unwrap_or_default())
        .find(|message| message["role"] == "tool")
        .expect("no answer from Bash");
    answer["content"].to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sandboxed_command_finds_no_exported_key() {
    for mode in ["plan", "auto"] {
        let answer = looked(mode).await;
        // It could look at Koda, or finding nothing would mean nothing.
        assert!(answer.contains("looked at koda"), "{mode}: {answer}");
        assert!(!answer.contains("KEY IN"), "{mode}: {answer}");
    }
}

/// Run by `Bash` in the sandbox, whose shell Koda started: look for the key
/// in what that Koda and the processes near this one started with.
#[test]
#[ignore = "run by the other test"]
fn look() {
    let key = format!("{KEY_START}{}", std::env::var("LOOK_FOR").unwrap());
    let koda: i32 = std::env::var("KODA_PID").unwrap().parse().unwrap();
    let own = std::process::id() as i32;
    for pid in std::iter::once(koda).chain((own - 200).max(1)..own + 200) {
        let Some(start) = started_with(pid) else {
            continue;
        };
        // The program's path comes first, after the argument count.
        let path = start[4..].split(|b| *b == 0).next().unwrap_or_default();
        let path = String::from_utf8_lossy(path);
        if pid == koda && path == env!("CARGO_BIN_EXE_koda") {
            println!("looked at koda");
        }
        // The other tests' processes near this one don't have this key.
        if start.windows(key.len()).any(|w| w == key.as_bytes()) {
            println!("KEY IN {path}");
        }
    }
}

/// The arguments and environment process `pid` started with, as `ps` reads
/// them.
fn started_with(pid: i32) -> Option<Vec<u8>> {
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut bytes = vec![0u8; 1 << 20];
    let mut len = bytes.len();
    // SAFETY: `name` has three entries, and the call writes at most `len`
    // bytes to `bytes` and sets `len` to how many.
    let failed = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            3,
            bytes.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    bytes.truncate(len);
    (failed == 0 && len > 4).then_some(bytes)
}
