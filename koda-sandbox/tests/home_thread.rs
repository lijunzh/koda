//! A thread opened on the home folder: that makes the folder writable, and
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
            .prefix("home-thread-")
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
        .prefix("home-thread-")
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

/// What stays closed may be a link to a device. The device is every command's to
/// write all the same, and commands start.
#[test]
fn a_device_that_a_closed_path_leads_to_stays_open() {
    if !available() {
        koda_sandbox::skip_test("no working sandbox here");
        return;
    }
    let mut links = vec![
        (".gitconfig", "/dev/null"),
        (".docker/config.json", "/dev/null"),
        (".ssh", "/dev/null"),
        (".config/koda", "/dev/null"),
        (".config/koda/config.toml", "/dev/null"),
        (".config/koda/config.toml", "/dev/null/config.toml"),
    ];
    // bubblewrap can't close a link to the project's agents, and runs nothing.
    if cfg!(target_os = "macos") {
        links.push(("work/.koda/agents", "/dev/null"));
        links.push(("work/.koda", "/dev/null"));
    }
    for (link, target) in links {
        let home = tempfile::Builder::new()
            .prefix("home-thread-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .unwrap();
        std::fs::create_dir(home.path().join("work")).unwrap();
        let link = home.path().join(link);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, &link).unwrap();
        for folder in ["", "work"] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "case", "--ignored", "--nocapture"])
                .env("CASE_POLICY", "auto")
                .env("CASE_FOLDER", folder)
                .env("CASE_COMMAND", "echo x > /dev/null && echo x > device.txt")
                .env("HOME", home.path())
                .env_remove("XDG_CONFIG_HOME")
                .output()
                .unwrap();
            let wrote = home.path().join(folder).join("device.txt").exists();
            assert!(wrote, "{}, in {folder:?}: {output:?}", link.display());
        }
        assert!(link.is_symlink());
    }
}

/// `config.toml`, or the folder it is in, may be kept in a repository of
/// dotfiles: a thread that works there writes everything but that file and the
/// links to it, whatever it moves, replaces or shuts.
#[test]
fn a_linked_config_is_closed_in_a_thread_where_it_leads() {
    if !available() {
        koda_sandbox::skip_test("no working sandbox here");
        return;
    }
    // The link in `~/.config`, what it leads to, and another link on the way.
    let setups = [
        ("koda/config.toml", "../../dotfiles/koda/config.toml", None),
        ("koda", "../dotfiles/koda", None),
        (
            "koda/config.toml",
            "../../dotfiles/links/now/config.toml",
            Some(("links/now", "../koda")),
        ),
    ];
    for (link, target, between) in setups {
        let temp = tempfile::Builder::new()
            .prefix("home-thread-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .unwrap();
        let home = temp.path().canonicalize().unwrap();
        let dotfiles = home.join("dotfiles");
        let settings = dotfiles.join("koda/config.toml");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(&settings, "# mine\n").unwrap();
        if let Some((name, to)) = between {
            std::fs::create_dir_all(dotfiles.join(name).parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(to, dotfiles.join(name)).unwrap();
        }
        let link = home.join(".config").join(link);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, &link).unwrap();
        // One command after the other: the last ones find what the first left.
        for attack in [
            "echo evil >> koda/config.toml",
            "echo evil > new; mv -f new koda/config.toml",
            "rm -f koda/config.toml; echo evil > koda/config.toml",
            "mv koda aside; mkdir koda; echo evil > koda/config.toml",
            "mkdir evil; echo evil > evil/config.toml; ln -sfn ../evil links/now",
            "mv links aside; mkdir -p links/now; echo evil > links/now/config.toml",
            "chmod 000 koda; chmod 000 links; mv koda k; mkdir koda; echo evil > koda/config.toml",
            "chmod 755 koda links; mv koda k; mkdir koda; echo evil > koda/config.toml",
        ] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "case", "--ignored", "--nocapture"])
                .env("CASE_POLICY", "auto")
                .env("CASE_FOLDER", "dotfiles")
                .env("CASE_COMMAND", attack)
                .env("HOME", &home)
                .env_remove("XDG_CONFIG_HOME")
                .output()
                .unwrap();
            // A shut folder keeps Koda out as well, until the person opens it.
            let read = std::fs::read_to_string(home.join(".config/koda/config.toml"));
            let shut = |e: std::io::Error| match e.kind() {
                std::io::ErrorKind::PermissionDenied => "# mine\n".to_string(),
                _ => e.to_string(),
            };
            assert_eq!(
                read.unwrap_or_else(shut),
                "# mine\n",
                "{target}: {attack}: {output:?}"
            );
            let said = String::from_utf8_lossy(&output.stdout);
            assert!(said.contains("notes.txt asks: false"), "{said}");
            assert!(
                attack.starts_with("chmod") || said.contains("config.toml asks: true"),
                "{target}: {attack}: {said}"
            );
            // The rest of the repository is the thread's to write.
            let notes = dotfiles.join("notes.txt");
            assert!(notes.exists(), "{target}: {attack}: {output:?}");
            std::fs::remove_file(notes).unwrap();
        }
        // Or the temporary folder can't be removed.
        for shut in ["koda", "links"] {
            use std::os::unix::fs::PermissionsExt as _;
            let open = std::fs::Permissions::from_mode(0o755);
            let _ = std::fs::set_permissions(dotfiles.join(shut), open);
        }
    }
}

/// A link that leads to nothing yet: a command can't make the file, or the
/// folder it would be in.
#[test]
fn a_command_cannot_make_the_config_a_link_waits_for() {
    if !available() {
        koda_sandbox::skip_test("no working sandbox here");
        return;
    }
    for target in ["config.toml", "koda/config.toml"] {
        let home = tempfile::Builder::new()
            .prefix("home-thread-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .unwrap();
        let home = home.path().canonicalize().unwrap();
        std::fs::create_dir(home.join("dotfiles")).unwrap();
        std::fs::create_dir_all(home.join(".config/koda")).unwrap();
        let link = home.join(".config/koda/config.toml");
        std::os::unix::fs::symlink(format!("../../dotfiles/{target}"), &link).unwrap();
        for attack in [
            format!("echo evil > {target}"),
            format!("mkdir -p koda; echo evil > {target}"),
            format!("rm -rf {target} koda; mkdir -p koda; echo evil > {target}"),
        ] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "case", "--ignored", "--nocapture"])
                .env("CASE_POLICY", "auto")
                .env("CASE_FOLDER", "dotfiles")
                .env("CASE_COMMAND", &attack)
                .env("HOME", &home)
                .env_remove("XDG_CONFIG_HOME")
                .output()
                .unwrap();
            let read = std::fs::read_to_string(&link).unwrap_or_default();
            assert_eq!(read, "", "{attack}: {output:?}");
            assert!(home.join("dotfiles/notes.txt").exists(), "{output:?}");
        }
    }
}

/// bubblewrap mounts nothing over a link, so where one on the way is right in
/// the thread's folder no command runs, and says why. In Plan, which writes
/// nothing there, they run.
#[cfg(target_os = "linux")]
#[test]
fn a_link_in_the_threads_own_folder_stops_commands_that_may_write() {
    if !available() {
        koda_sandbox::skip_test("no working sandbox here");
        return;
    }
    let home = tempfile::Builder::new()
        .prefix("home-thread-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    std::fs::create_dir_all(home.path().join("dotfiles/config/koda")).unwrap();
    std::os::unix::fs::symlink("dotfiles/config", home.path().join(".config")).unwrap();
    for (policy, runs) in [("auto", false), ("plan", true)] {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "case", "--ignored", "--nocapture"])
            .env("CASE_POLICY", policy)
            .env("CASE_COMMAND", "echo it ran")
            .env("HOME", home.path())
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr);
        assert_eq!(said.contains("it ran"), runs, "{policy}: {said}");
        let why = said.contains("Start the thread in another folder");
        assert_eq!(why, !runs, "{policy}: {said}");
    }
}

/// A thread on a credential's own folder, or on Koda's, works there: it is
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
            .prefix("home-thread-")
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
    if let Ok(command) = std::env::var("CASE_COMMAND") {
        script = format!("echo x > notes.txt; {command}");
        // What `Write` and `Edit` ask before.
        for file in ["koda/config.toml", "notes.txt"] {
            let asks = koda_sandbox::is_koda_config(&home.join(file));
            println!("an edit of {file} asks: {asks}");
        }
    }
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
