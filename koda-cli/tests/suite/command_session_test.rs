//! The commands of a `koda exec` run from a terminal have a session of their
//! own, not that terminal's. No API key, no model: the model is a local stub.
//!
//! It needs the running binary in a terminal: a test process has none for a
//! command to inherit.
#![cfg(unix)]

use koda_test_utils::openai::{chat_requests, model, text, tool_call};
use serde_json::{Value, json};
use std::io::Read as _;
use std::time::Duration;

/// Prints `<name>=0` when the command has a terminal, another number when
/// it has none.
fn ask(name: &str) -> String {
    format!("(: < /dev/tty) 2> /dev/null; echo {name}=$?")
}

/// The number [`ask`] printed for `name`, in what the model was sent.
fn answer(sent: &str, name: &str) -> Option<u32> {
    // The command itself is in there too, with `$?` for the number.
    sent.split(&format!("{name}=")).skip(1).find_map(|rest| {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    })
}

/// Run `koda exec` in a terminal of its own, in `mode`, with a command
/// started each way there is, and return what the model was sent last.
async fn run_in_a_terminal(mode: &str) -> String {
    let server = model(vec![
        tool_call("a", "Bash", json!({"command": ask("foreground")})),
        tool_call(
            "b",
            "Bash",
            json!({"command": ask("background"), "background": true}),
        ),
        tool_call(
            "c",
            "Monitor",
            json!({"command": ask("monitor"), "description": "one line"}),
        ),
        tool_call(
            "d",
            "Bash",
            json!({"command": ask("terminal"), "background": true, "tty": true}),
        ),
        text("Done."),
    ])
    .await;
    let home = tempfile::tempdir().unwrap();
    let pty = koda_sandbox::pty::open().unwrap();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_koda"));
    command
        .args(["exec", "Go on", "--mode", mode])
        .args(["--provider", "lmstudio", "--model", "stub"])
        .args(["--base-url", &server.url()])
        .arg("--project-root")
        .arg(home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .kill_on_drop(true);
    koda_sandbox::pty::attach(&mut command, &pty.terminal).unwrap();
    let mut koda = command.spawn().unwrap();
    drop(command);
    drop(pty.terminal);
    // Read what it prints, so it never waits to print more.
    let mut screen = std::fs::File::from(pty.controller);
    let shown = tokio::task::spawn_blocking(move || {
        let mut shown = Vec::new();
        // Linux ends a terminal nobody holds with an error, not an end.
        let _ = screen.read_to_end(&mut shown);
        String::from_utf8_lossy(&shown).into_owned()
    });
    let status = tokio::time::timeout(Duration::from_secs(50), koda.wait())
        .await
        .expect("koda hung")
        .unwrap();
    assert!(status.success(), "{mode}: {}", shown.await.unwrap());

    let last = chat_requests(&server).await.pop().unwrap();
    let messages = last["messages"].as_array().unwrap().iter();
    messages
        .filter(|m| m["role"] != "system")
        .map(Value::to_string)
        .collect()
}

/// However a command starts, it has no terminal but one Koda opened for it:
/// not the one Koda runs in.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_has_no_terminal_but_its_own() {
    if !koda_sandbox::is_available() {
        koda_sandbox::skip_test(format_args!("kernel sandbox not available on this host"));
        return;
    }
    for mode in ["auto", "plan"] {
        let sent = run_in_a_terminal(mode).await;
        for name in ["foreground", "background", "monitor"] {
            let status = answer(&sent, name);
            assert!(status.is_some(), "{mode}: no answer from {name}: {sent}");
            assert_ne!(status, Some(0), "{mode}: {name} has a terminal: {sent}");
        }
        assert_eq!(answer(&sent, "terminal"), Some(0), "{mode}: {sent}");
    }
}
