//! What a sandboxed command can reach on macOS besides files and TCP: Unix
//! sockets and Mach services.
//!
//! A Unix socket can lead out of the sandbox: Docker's or OrbStack's runs a
//! container with the home folder mounted, ssh-agent's signs with the
//! user's keys. A Mach service can too: the pasteboard reads and writes the
//! clipboard. Codex and Anthropic's sandbox-runtime allow no Unix socket
//! unless configured and name the Mach services they allow; so does Koda,
//! with network access through its proxy (Auto) and offline (Plan).
#![cfg(target_os = "macos")]

use std::io::Write;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::Command;

use koda_sandbox::SandboxPolicy;
use koda_sandbox::seatbelt::{build_command, build_command_with_proxy};

/// A listener at `socket` that greets whoever connects.
fn greet(socket: &Path) {
    let listener = UnixListener::bind(socket).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let _ = stream.unwrap().write_all(b"hello from the socket\n");
        }
    });
}

/// What `script` prints run directly, or in `sandboxed`'s sandbox.
async fn run(sandboxed: Option<tokio::process::Command>, script: &str) -> String {
    let output = match sandboxed {
        Some(mut command) => command.output().await.unwrap(),
        None => Command::new("sh").args(["-c", script]).output().unwrap(),
    };
    String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
}

/// The sandboxes Auto and Plan run commands in: through the proxy, and
/// offline. The proxy port needn't be listening: nothing here uses it.
fn auto_and_plan(script: &str, project: &Path) -> [(&'static str, tokio::process::Command); 2] {
    let auto = build_command_with_proxy(
        script,
        project,
        &SandboxPolicy::strict_default(),
        1,
        false,
        false,
    )
    .unwrap();
    let mut offline = SandboxPolicy::strict_default();
    offline.net.offline = true;
    let plan = build_command(script, project, &offline).unwrap();
    [("auto", auto), ("plan", plan)]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sandboxed_command_cannot_connect_to_a_unix_socket() {
    let dir = tempfile::Builder::new()
        .prefix("ipc-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let root = dir.path().canonicalize().unwrap();
    let socket = root.join("s.sock");
    greet(&socket);
    let script = format!("/usr/bin/nc -U -w 2 '{}' < /dev/null", socket.display());

    // The client works: unsandboxed, it is greeted.
    assert!(run(None, &script).await.contains("hello from the socket"));
    for (mode, command) in auto_and_plan(&script, &root) {
        let text = run(Some(command), &script).await;
        assert!(!text.contains("hello from the socket"), "{mode}: {text}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sandboxed_command_cannot_read_the_clipboard() {
    // Only where this session has a pasteboard to reach at all.
    let script = "/usr/bin/pbpaste > /dev/null && echo pasteboard reached";
    if !run(None, script).await.contains("pasteboard reached") {
        koda_sandbox::skip_test("no pasteboard in this session");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for (mode, command) in auto_and_plan(script, &root) {
        let text = run(Some(command), script).await;
        assert!(!text.contains("pasteboard reached"), "{mode}: {text}");
    }
}
