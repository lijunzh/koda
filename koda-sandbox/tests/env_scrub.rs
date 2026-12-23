//! A command run by any of Koda's runtimes doesn't see the keys in Koda's
//! own environment (#1228): the sandbox's builders clear the environment and
//! add back only an allowlist. `env::scrub` has unit tests; this checks the
//! commands the runtimes really build, so dropping the call from a builder
//! fails here. A proxy's address comes through without the user and password
//! in it.
//!
//! The keys must be in the environment of the process that builds the
//! command, and a test may not change its own, so each case runs this test
//! binary again with them set: [`case`] builds the command and prints what
//! `env` showed it.
#![cfg(unix)]

use std::path::PathBuf;
use std::process::Command;

use koda_sandbox::{Loopback, SandboxPolicy, SandboxRuntime, SandboxTransformRequest};

const SECRETS: &[(&str, &str)] = &[
    ("OPENAI_API_KEY", "sk-env-scrub-test-openai"),
    ("ANTHROPIC_API_KEY", "sk-ant-env-scrub-test"),
    ("GITHUB_TOKEN", "ghp_env_scrub_test"),
    ("AWS_SECRET_ACCESS_KEY", "env-scrub-test-aws"),
];

/// (a proxy variable, what Koda has in it, what the command gets)
const PROXIES: &[(&str, &str, &str)] = &[
    (
        "HTTPS_PROXY",
        "http://upper-https:pw-upper-https@proxy.invalid:1",
        "http://proxy.invalid:1",
    ),
    (
        "HTTP_PROXY",
        "http://upper-http:pw-upper-http@proxy.invalid:2",
        "http://proxy.invalid:2",
    ),
    (
        "https_proxy",
        "http://lower-https:pw-lower-https@proxy.invalid:3",
        "http://proxy.invalid:3",
    ),
    (
        "http_proxy",
        "http://lower-http:pw-lower-http@proxy.invalid:4",
        "http://proxy.invalid:4",
    ),
];

fn available() -> bool {
    #[cfg(target_os = "linux")]
    return koda_sandbox::bwrap::is_available();
    #[cfg(not(target_os = "linux"))]
    true
}

/// What `env` printed under `runtime` ("sandbox", "offline" for the sandbox
/// with no network, as in Plan, or "none"), with the keys and the proxies in
/// the building process's environment.
fn env_under(runtime: &str) -> String {
    let project = tempfile::Builder::new()
        .prefix("env-scrub-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "case", "--ignored", "--nocapture"])
        .env("CASE_RUNTIME", runtime)
        .env("CASE_PROJECT", project.path());
    for (name, value) in SECRETS {
        command.env(name, value);
    }
    for (name, value, _) in PROXIES {
        command.env(name, value);
    }
    let output = command.output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(text.contains("case ran"), "{text}");
    text
}

#[track_caller]
fn assert_scrubbed(runtime: &str) {
    let seen = env_under(runtime);
    for (name, value) in SECRETS {
        assert!(
            !seen.contains(value),
            "{runtime}: the command saw {name}:\n{seen}"
        );
    }
    let is_proxy = |line: &&str| {
        PROXIES
            .iter()
            .any(|(name, ..)| line.starts_with(&format!("{name}=")))
    };
    let mut got: Vec<&str> = seen.lines().filter(is_proxy).collect();
    let mut expected: Vec<String> = PROXIES
        .iter()
        .map(|(name, _, address)| format!("{name}={address}"))
        .collect();
    got.sort_unstable();
    expected.sort_unstable();
    assert_eq!(got, expected, "{runtime}: the proxies the command saw");
    // The allowlist still comes through: the command can find programs.
    assert!(seen.contains("PATH="), "{runtime}: no PATH:\n{seen}");
}

#[test]
fn a_sandboxed_command_sees_no_api_keys() {
    if !available() {
        koda_sandbox::skip_test("no working sandbox here");
        return;
    }
    assert_scrubbed("sandbox");
}

#[test]
fn a_sandboxed_command_with_no_network_sees_no_api_keys() {
    if !available() {
        koda_sandbox::skip_test("no working sandbox here");
        return;
    }
    assert_scrubbed("offline");
}

#[test]
fn a_command_on_a_machine_with_no_sandbox_sees_no_api_keys() {
    assert_scrubbed("none");
}

/// Run by [`env_under`]: build `env` with `CASE_RUNTIME` and run it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by the other tests"]
async fn case() {
    let project = PathBuf::from(std::env::var("CASE_PROJECT").unwrap());
    let kind = std::env::var("CASE_RUNTIME").unwrap();
    let mut policy = SandboxPolicy::strict_default();
    policy.net.offline = kind == "offline";
    let request = SandboxTransformRequest {
        command: "env",
        project_root: &project,
        policy: &policy,
        proxy_port: None,
        loopback: &Loopback::default(),
    };
    let runtime: Box<dyn SandboxRuntime> = match kind.as_str() {
        "none" => Box::new(koda_sandbox::UnsandboxedRuntime),
        _ => koda_sandbox::current_runtime(),
    };
    let mut command = runtime.transform(request).unwrap().command;
    let output = command.output().await.unwrap();
    println!(
        "{}{}case ran",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
