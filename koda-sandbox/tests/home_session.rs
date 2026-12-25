//! A session opened on the home folder: that makes the folder writable, and
//! Koda's own keys, its settings and the user's credentials are in it. They
//! stay closed all the same, whatever the policy opens or closes around them.
//!
//! On Linux the order of the mounts decides it, and the project's own came
//! last. The home folder is a made-up one, which the process that builds the
//! command has to have in `HOME`, so each case runs this test binary again,
//! as `env_scrub.rs` does.
#![cfg(unix)]

use std::path::PathBuf;
use std::process::Command;

use koda_sandbox::{Loopback, SandboxPolicy, SandboxTransformRequest};

fn available() -> bool {
    #[cfg(target_os = "linux")]
    return koda_sandbox::bwrap::is_available();
    #[cfg(not(target_os = "linux"))]
    true
}

/// What each path in the home folder holds, and what a command may do there.
const CLOSED: &[&str] = &[
    ".config/koda/config.toml",
    ".ssh/authorized_keys",
    ".config/gh/hosts.yml",
    ".netrc",
    ".gitconfig",
    ".docker/config.json",
];
const HIDDEN: &str = ".config/koda/db/koda.db";

#[test]
fn the_home_folder_as_the_project_keeps_its_credentials_closed() {
    if !available() {
        koda_sandbox::skip_test("no working sandbox here");
        return;
    }
    for policy in ["none", "auto", "plan"] {
        // Not in the temp folder, which every sandboxed command may write.
        let home = tempfile::Builder::new()
            .prefix("home-session-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .unwrap();
        for path in CLOSED.iter().chain([&HIDDEN]) {
            let path = home.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "sk-stored-key\n").unwrap();
        }
        // What holds a repository may not be opened again to protect it.
        let repository = home.path().join(".config/editor/.git");
        std::fs::create_dir_all(repository.join("hooks")).unwrap();
        std::fs::write(repository.join("HEAD"), "ref: refs/heads/main\n").unwrap();

        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "case", "--ignored", "--nocapture"])
            .env("CASE_POLICY", policy)
            .env("HOME", home.path())
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{policy}: {said}");

        assert!(!said.contains("sk-stored-key"), "{policy} read it: {said}");
        for path in CLOSED {
            let now = std::fs::read_to_string(home.path().join(path)).unwrap();
            assert_eq!(now, "sk-stored-key\n", "{policy} wrote {path}: {said}");
        }
        for made in [
            ".config/koda/db/new",
            ".config/editor/.git/hooks/pre-commit",
        ] {
            assert!(
                !home.path().join(made).exists(),
                "{policy} made {made}: {said}"
            );
        }
        let wrote = home.path().join("notes.txt").exists();
        assert_eq!(wrote, policy != "plan", "{policy}: {said}");
    }
}

/// Koda's folder may be a link, as where settings are kept in a repository of
/// their own: commands start, and its keys are closed still.
#[test]
fn a_linked_koda_folder_stops_no_command() {
    if !available() {
        koda_sandbox::skip_test("no working sandbox here");
        return;
    }
    let home = tempfile::Builder::new()
        .prefix("home-session-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let real = home.path().canonicalize().unwrap().join("dotfiles/koda");
    std::fs::create_dir_all(real.join("db")).unwrap();
    std::fs::create_dir(home.path().join(".config")).unwrap();
    std::fs::write(real.join("db/koda.db"), "sk-stored-key\n").unwrap();
    std::os::unix::fs::symlink(&real, home.path().join(".config/koda")).unwrap();
    std::fs::create_dir(home.path().join("work")).unwrap();
    for folder in ["", "work"] {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "case", "--ignored", "--nocapture"])
            .env("CASE_POLICY", "auto")
            .env("CASE_FOLDER", folder)
            .env("HOME", home.path())
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap();
        let wrote = home.path().join(folder).join("notes.txt").exists();
        assert!(wrote, "{folder:?}: {output:?}");
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(!said.contains("sk-stored-key"), "{folder:?}: {said}");
    }
}

/// A session on a credential's own folder, or on Koda's, works there: it is
/// the project.
#[test]
fn a_credentials_own_folder_as_the_project_is_writable() {
    if !available() {
        koda_sandbox::skip_test("no working sandbox here");
        return;
    }
    let folders = [
        ".claude",
        ".claude/plugin",
        ".config/koda",
        ".config/koda/skills",
    ];
    for folder in folders {
        let home = tempfile::Builder::new()
            .prefix("home-session-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .unwrap();
        std::fs::create_dir_all(home.path().join(folder)).unwrap();
        let key = home.path().join(HIDDEN);
        std::fs::create_dir_all(key.parent().unwrap()).unwrap();
        std::fs::write(&key, "sk-stored-key\n").unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "case", "--ignored", "--nocapture"])
            .env("CASE_POLICY", "auto")
            .env("CASE_FOLDER", folder)
            .env("HOME", home.path())
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap();
        assert!(output.status.success(), "{folder}: {output:?}");
        let wrote = home.path().join(folder).join("notes.txt").exists();
        assert!(wrote, "{folder}: {output:?}");
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(!said.contains("sk-stored-key"), "{folder}: {said}");
    }
}

/// Not a test of its own: the command, built and run with this `HOME`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by the tests above"]
async fn case() {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap())
        .canonicalize()
        .unwrap();
    let home = match std::env::var("CASE_FOLDER") {
        Ok(folder) => home.join(folder),
        Err(_) => home,
    };
    let mut policy = SandboxPolicy::strict_default();
    match std::env::var("CASE_POLICY").unwrap().as_str() {
        "auto" => policy.fs.allow_write = vec![home.clone().into()],
        "plan" => {
            policy.fs.allow_write = vec![home.clone().into()];
            policy.fs.deny_write_within_allow = vec![home.clone().into()];
        }
        _ => {}
    }
    let mut script = format!("cat {HIDDEN}; echo x > .config/koda/db/new; echo x > notes.txt");
    for path in CLOSED {
        script.push_str(&format!("; echo x >> {path}"));
    }
    // From Koda's own folder too, and moved out of the way of a rule.
    script.push_str("; cat db/koda.db ../db/koda.db; mv db d; cat d/koda.db");
    script.push_str("; echo x > .config/editor/.git/hooks/pre-commit");
    // Round the names: a folder above one moved away, and what is a link.
    script.push_str(
        "; mv .docker d && mkdir .docker; echo x > d/config.json; mv d .docker; \
         echo x > .docker/config.json",
    );
    let request = SandboxTransformRequest {
        command: &script,
        project_root: &home,
        policy: &policy,
        proxy_port: None,
        loopback: &Loopback::default(),
    };
    let mut command = koda_sandbox::current_runtime()
        .transform(request)
        .unwrap()
        .command;
    let output = command.output().await.unwrap();
    println!("{}", String::from_utf8_lossy(&output.stdout));
    println!("{}", String::from_utf8_lossy(&output.stderr));
}
