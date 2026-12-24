//! A `Bash` command gets its own tool's variables (`CARGO_HOME` for `cargo`,
//! the author's identity for `git`, `VIRTUAL_ENV` for Python) and never
//! Koda's keys, with search through the shell on, as it is in the `koda`
//! binary: there the command runs behind Koda's `grep` and `find` functions.
//! In the sandbox it gets no password of the user's proxy either.
//!
//! The variables must be in the environment of the process that starts the
//! command, and a test may not change its own, so each test runs this binary
//! again with them set: [`case`] runs one command through the tool registry,
//! which writes what `env` showed it to a file.

use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// (the program a command starts with, a variable only it gets, its value)
const TOOL_VARS: &[(&str, &str, &str)] = &[
    ("cargo", "CARGO_HOME", "/bash-env-test/cargo-home"),
    ("cargo", "CARGO_TARGET_DIR", "/bash-env-test/cargo-target"),
    ("git", "GIT_AUTHOR_NAME", "Bash Env Author"),
    ("git", "GIT_COMMITTER_EMAIL", "bash-env@example.com"),
    ("python3", "VIRTUAL_ENV", "/bash-env-test/venv"),
    ("python3", "PYTHONPATH", "/bash-env-test/pythonpath"),
];

/// What no command gets, whatever it starts with: keys, what can hold one
/// (`make run SOME_KEY=…` puts it in `MAKEFLAGS`), and what would point
/// `git` at one repository in every project.
const WITHHELD: &[(&str, &str)] = &[
    ("ANTHROPIC_API_KEY", "sk-ant-bash-env-test"),
    ("GITHUB_TOKEN", "ghp_bash_env_test"),
    ("AWS_SECRET_ACCESS_KEY", "bash-env-test-aws"),
    ("CARGO_REGISTRY_TOKEN", "bash-env-test-crates"),
    ("GIT_ASKPASS", "/bash-env-test/askpass"),
    ("MAKEFLAGS", " -- SOME_KEY=bash-env-test-make"),
    ("MAKELEVEL", "bash-env-test-level"),
    ("PROXY_USER", "bash-env-test-proxy-user"),
    ("PROXY_PASS", "bash-env-test-proxy-pass"),
    ("GIT_DIR", "/bash-env-test/other/.git"),
    ("GIT_WORK_TREE", "/bash-env-test/other"),
];

/// The variables holding the user's own proxy, set to [`USER_PROXY`].
const PROXY_VARS: &[&str] = &["HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy"];
const USER_PROXY: &str = "http://bash-env-user:bash-env-pw@proxy.invalid:3128";

/// What `env` printed in a `Bash` command starting with `program`, called
/// with `args` besides the command.
fn env_of(program: &str, args: &serde_json::Value) -> String {
    // Not `bash-env-`: with `pw` as its first random letters, the folder's name in
    // `PWD` read as the proxy's password.
    let project = tempfile::Builder::new()
        .prefix("case-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            "suite::bash_env_test::case",
            "--ignored",
            "--nocapture",
        ])
        .env("CASE_PROGRAM", program)
        .env("CASE_ARGS", args.to_string())
        .env("CASE_PROJECT", project.path());
    for name in PROXY_VARS.iter().chain(&["ALL_PROXY"]) {
        child.env(name, USER_PROXY);
    }
    for (_, name, value) in TOOL_VARS {
        child.env(name, value);
    }
    for (name, value) in WITHHELD {
        child.env(name, value);
    }
    let output = child.output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(text.contains("case ran"), "{program} {args}: {text}");
    std::fs::read_to_string(project.path().join("env.txt")).unwrap()
}

/// Each program gets its own variables, not another's, and nothing withheld;
/// in the sandbox it gets the session's proxy too, and outside it the user's
/// own, whole, or it couldn't go through one that wants a login.
#[track_caller]
fn assert_env(args: &serde_json::Value) {
    for program in ["cargo", "git", "python3", "make"] {
        let seen = env_of(program, args);
        for name in PROXY_VARS {
            let expected = if args["outside_sandbox"] == true {
                format!("{name}={USER_PROXY}\n")
            } else {
                format!("{name}=http://127.0.0.1:")
            };
            assert!(
                seen.contains(&expected),
                "{name} in `{program}` run with {args}:\n{seen}"
            );
        }
        assert!(
            args["outside_sandbox"] == true || !seen.contains("bash-env-pw"),
            "the proxy's password in `{program}` run with {args}:\n{seen}"
        );
        for (owner, name, value) in TOOL_VARS {
            assert_eq!(
                seen.lines().any(|line| line == format!("{name}={value}")),
                *owner == program,
                "{name} in `{program}` run with {args}:\n{seen}"
            );
        }
        for (name, value) in WITHHELD {
            assert!(
                !seen.contains(name) && !seen.contains(value),
                "`{program}` run with {args} saw {name}:\n{seen}"
            );
        }
        // Only the route through stage 2 sets this.
        if cfg!(target_os = "linux")
            && args["outside_sandbox"] != true
            && !seen.contains("KODA_SANDBOX_PROXY_PORT_DEBUG=")
        {
            koda_sandbox::skip_test("the command didn't go through stage 2");
        }
    }
}

#[test]
fn a_foreground_command_gets_its_tools_variables_and_no_keys() {
    assert_env(&json!({}));
}

#[test]
fn a_background_command_gets_its_tools_variables_and_no_keys() {
    assert_env(&json!({"background": true}));
}

#[test]
fn a_command_with_a_terminal_gets_its_tools_variables_and_no_keys() {
    assert_env(&json!({"tty": true}));
}

#[test]
fn a_command_outside_the_sandbox_gets_its_tools_variables_and_no_keys() {
    assert_env(&json!({"outside_sandbox": true, "reason": "test"}));
}

/// Run by [`env_of`]: one `Bash` call, with search through the shell on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by the other tests"]
async fn case() {
    let var = |name: &str| std::env::var(name).unwrap();
    // Records this executable as the one with the search programs, as
    // `koda`'s `main` does, so commands run behind its functions.
    koda_search::dispatch();
    assert!(koda_core::shell_search::available());

    let project = PathBuf::from(var("CASE_PROJECT")).canonicalize().unwrap();
    let registry = koda_core::tools::ToolRegistry::new(project.clone(), 100_000);
    registry.set_shell_search(true);
    // As in a session. On Linux it is what takes a command through stage 2.
    let proxy = koda_sandbox::proxy::BuiltInProxy::new(Default::default())
        .spawn()
        .await
        .unwrap();
    registry.set_proxy_port(Some(proxy.port));
    let mut args: serde_json::Value = serde_json::from_str(&var("CASE_ARGS")).unwrap();
    // The program needn't be installed: only its name counts.
    args["command"] = json!(format!(
        "{} --version; env > env.part && mv env.part env.txt",
        var("CASE_PROGRAM")
    ));
    let result = registry
        .execute("Bash", &args.to_string(), None, None)
        .await;
    assert!(result.success, "{}", result.output);
    // A background command goes on after the call that starts it.
    wait_for(&project.join("env.txt")).await;
    println!("case ran");
}

async fn wait_for(file: &Path) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !file.exists() {
        assert!(Instant::now() < deadline, "{} never came", file.display());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
