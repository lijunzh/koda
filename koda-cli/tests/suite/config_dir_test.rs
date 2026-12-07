//! Every per-user path follows `XDG_CONFIG_HOME`, as the database does.
//!
//! The eval harness isolates each run by pointing `XDG_CONFIG_HOME` at a
//! fresh directory. Global memory and user agents used to be built from
//! `$HOME/.config/koda`, so a run could read the user's real files. Here
//! `HOME` and `XDG_CONFIG_HOME` are different temp directories, and nothing
//! may come from the one under `HOME`.

use koda_test_utils::network::ScriptedServer;
use std::path::Path;
use std::process::Command;

fn koda_bin() -> String {
    env!("CARGO_BIN_EXE_koda").to_string()
}

/// Run headless koda against a scripted server, with separate HOME and
/// config dirs.
fn run(home: &Path, xdg: &Path, project: &Path, responses: &str) -> (String, bool) {
    run_against(home, xdg, project, &ScriptedServer::start(responses))
}

/// [`run`] against a server the caller keeps, to read what was sent.
fn run_against(home: &Path, xdg: &Path, project: &Path, server: &ScriptedServer) -> (String, bool) {
    let output = Command::new(koda_bin())
        .args(["exec", "go", "--mode", "auto"])
        .arg("--project-root")
        .arg(project)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", xdg)
        .args(server.koda_args())
        .output()
        .expect("failed to run koda");
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    (stderr, output.status.success())
}

#[test]
fn global_instructions_are_read_from_xdg_config_home_only() {
    let (home, xdg, project) = (tempdir(), tempdir(), tempdir());
    for (folder, rule) in [
        (xdg.path().join("koda"), "xdg-rule"),
        (home.path().join(".config/koda"), "home-rule"),
    ] {
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("AGENTS.md"), rule).unwrap();
    }
    let server = ScriptedServer::start(&serde_json::json!([{"text": "done"}]).to_string());
    let (stderr, ok) = run_against(home.path(), xdg.path(), project.path(), &server);
    assert!(ok, "koda failed:\n{stderr}");
    let sent = serde_json::to_string(&server.chat_messages()).unwrap();
    assert!(
        sent.contains("xdg-rule"),
        "global AGENTS.md missing: {sent}"
    );
    assert!(
        !sent.contains("home-rule"),
        "AGENTS.md under HOME was read: {sent}"
    );
}

#[test]
fn user_agents_are_read_from_xdg_config_home_only() {
    let (home, xdg, project) = (tempdir(), tempdir(), tempdir());
    let agent = |name: &str| {
        serde_json::json!({
            "name": name,
            "description": format!("{name} probe"),
            "system_prompt": "Probe.",
            "trust": "plan"
        })
        .to_string()
    };
    for (root, name) in [
        (xdg.path().join("koda/agents"), "xdg-probe"),
        (home.path().join(".config/koda/agents"), "home-probe"),
    ] {
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(format!("{name}.json")), agent(name)).unwrap();
    }
    let responses = serde_json::json!([
        {"tool": "ListAgents", "args": {}},
        {"text": "listed"}
    ])
    .to_string();
    let (stderr, ok) = run(home.path(), xdg.path(), project.path(), &responses);
    assert!(ok, "koda failed:\n{stderr}");
    assert!(
        stderr.contains("xdg-probe"),
        "agent under XDG_CONFIG_HOME missing:\n{stderr}"
    );
    assert!(
        !stderr.contains("home-probe"),
        "agent under HOME was read:\n{stderr}"
    );
}

fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}
