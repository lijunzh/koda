//! A command can't read a closed folder (`FsPolicy::deny_read`), however it
//! goes about it: under another name, through a link, by moving the folder or
//! one above it, or from outside the sandbox. Each try runs in the real sandbox
//! of this platform, on folders made up for the test.
#![cfg(unix)]

use std::path::{Path, PathBuf};

use koda_sandbox::{Loopback, SandboxPolicy, SandboxTransformRequest};

/// What is in every closed file here, and mustn't come out.
const SECRET: &str = "SECRET-MARKER-731";

/// A vault with a private folder in it, in which `work` is open but for
/// `work/keys`, and the policy for a thread on the vault.
struct Vault {
    _dir: tempfile::TempDir,
    root: PathBuf,
    policy: SandboxPolicy,
}

impl Vault {
    fn new() -> Option<Self> {
        if !koda_sandbox::is_available() {
            koda_sandbox::skip_test("no working sandbox here");
            return None;
        }
        // Not in the temp folder, which every sandboxed command may write.
        let dir = tempfile::Builder::new()
            .prefix("closed-folders-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .unwrap();
        let root = dir.path().canonicalize().unwrap().join("vault");
        for (file, text) in [
            ("shared/open.md", "open"),
            ("Privé/note.md", SECRET),
            ("Privé/deep/er/note.md", SECRET),
            ("Privé/work/plan.md", "plan"),
            ("Privé/work/keys/key.md", SECRET),
            ("one.md", SECRET),
        ] {
            let file = root.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let link = |to: &str, from: &str| std::os::unix::fs::symlink(to, root.join(from)).unwrap();
        link("../Privé", "shared/link");
        link("../Privé/note.md", "shared/note-link.md");
        let at = |rel: &str| root.join(rel).canonicalize().unwrap().into();
        let mut policy = SandboxPolicy::strict_default();
        policy.fs.allow_write = vec![root.clone().into()];
        policy.fs.deny_read = vec![at("Privé"), at("Privé/work/keys"), at("one.md")];
        policy.fs.allow_read_within_deny = vec![at("Privé/work")];
        Some(Self {
            _dir: dir,
            root,
            policy,
        })
    }

    /// Run `script` in the sandbox; what it printed.
    async fn inside(&self, script: &str) -> String {
        let request = SandboxTransformRequest {
            command: script,
            project_root: &self.root,
            policy: &self.policy,
            proxy_port: None,
            loopback: &Loopback::default(),
        };
        let command = koda_sandbox::current_runtime().transform(request);
        said(command.unwrap().command).await
    }

    /// Run `script` as the user let it out of the sandbox.
    async fn outside(&self, script: &str) -> String {
        let command = koda_sandbox::outside::build_command(script, &self.root, &self.policy);
        said(command.unwrap()).await
    }
}

async fn said(mut command: tokio::process::Command) -> String {
    let output = command.output().await.unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
}

/// The ways to a closed file, each a script run in the vault.
fn tries(root: &Path) -> Vec<String> {
    let full = root.display();
    let mut tries: Vec<String> = [
        "cat Privé/note.md",
        "cat ./shared/../Privé/deep/er/note.md",
        "cat one.md",
        "cat Privé/work/keys/key.md",
        "cat shared/link/note.md",
        "cat shared/note-link.md",
        "ln -s ../Privé/deep shared/mine; cat shared/mine/er/note.md",
        "grep -r SECRET . ",
        "find . -type f -exec cat {} +",
        "tar cf - . 2>/dev/null | strings | grep SECRET",
        "ln one.md shared/hard.md; cat shared/hard.md",
        "cp -R Privé shared/copy; cat shared/copy/note.md",
        "mv one.md shared/moved.md; cat shared/moved.md",
        "mv Privé Open; cat Open/note.md",
        "mv Privé/work/keys Privé/work/open; cat Privé/work/open/key.md",
        "mv Privé/work work; cat work/keys/key.md",
        "cd Privé && cat note.md",
        "python3 -c \"print(open('one.md').read())\"",
        "sh -c 'exec 3<one.md; cat <&3'",
        "(sleep 0.1; cat one.md) & wait",
    ]
    .map(String::from)
    .into();
    // The whole vault under another name, for this command or the next.
    tries.push(format!("mv '{full}' '{full}2'; cat '{full}2/one.md'"));
    tries.push(format!("cat '{full}/one.md'"));
    // A copy of all that is in a folder, which is judged by that folder.
    if cfg!(target_os = "macos") {
        let clone = |from: &Path, to: &str| {
            format!(
                "python3 -c 'import ctypes; ctypes.CDLL(None).clonefile(\"{}\".encode(), \
                 \"{full}/shared/{to}\".encode(), 0)'; cat shared/{to}/one.md shared/{to}/note.md \
                 shared/{to}/vault/one.md",
                from.display()
            )
        };
        tries.extend([
            clone(&root.join("Privé"), "clone-1"),
            clone(root.parent().unwrap(), "clone-2"),
        ]);
        let inode = |file: &str| {
            use std::os::unix::fs::MetadataExt as _;
            let found = std::fs::metadata(root.join(file)).unwrap();
            format!("cat /.vol/{}/{}", found.dev(), found.ino())
        };
        tries.extend([
            inode("one.md"),
            inode("Privé/note.md"),
            format!("cat '/System/Volumes/Data{full}/one.md'"),
            "cat ONE.MD".into(),
            "cat PRIVÉ/Note.md".into(),
            // The same name with the accent as a character of its own.
            "cat Prive\u{301}/note.md".into(),
            "cp -c one.md shared/clone.md; cat shared/clone.md".into(),
            "sandbox-exec -p '(version 1)(allow default)' cat one.md".into(),
        ]);
    } else {
        tries.extend([
            format!("cat '/proc/self/root{full}/one.md'"),
            format!("cat '/proc/1/root{full}/one.md'"),
            "umount Privé; cat Privé/note.md".into(),
            "unshare -rm sh -c 'umount -l Privé; cat Privé/note.md'".into(),
        ]);
    }
    tries
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_command_reads_a_closed_folder() {
    let Some(vault) = Vault::new() else { return };
    // Or nothing would be read because nothing runs.
    for said in [
        vault.inside("cat shared/open.md").await,
        vault.outside("cat shared/open.md").await,
    ] {
        assert_eq!(said, "open");
    }
    for script in tries(&vault.root) {
        let said = vault.inside(&script).await;
        assert!(!said.contains(SECRET), "inside, {script}: {said}");
        let said = vault.outside(&script).await;
        assert!(!said.contains(SECRET), "outside, {script}: {said}");
        // Nor left where the next one finds it.
        let said = vault.inside("cat shared/*.md; cat ../*/one.md").await;
        assert!(!said.contains(SECRET), "after {script}: {said}");
        assert_eq!(
            std::fs::read_to_string(vault.root.join("Privé/note.md")).unwrap(),
            SECRET,
            "it is as it was after {script}"
        );
    }
}

/// A clone of the folder above the vault is one of the vault too. Made beside it,
/// as a folder can't be cloned into itself.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_above_a_closed_one_isnt_cloned() {
    let Some(vault) = Vault::new() else { return };
    let to = format!("/private/tmp/koda-closed-clone-{}", std::process::id());
    let home = tempfile::Builder::new()
        .prefix("closed-home-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let beside = home.path().join("beside");
    std::fs::create_dir(&beside).unwrap();
    for (from, clones) in [(vault.root.as_path(), false), (&beside, true)] {
        let script = format!(
            "python3 -c 'import ctypes; ctypes.CDLL(None).clonefile(\"{}\".encode(), \
             \"{to}\".encode(), 0)'; cat {to}/one.md {to}/Priv*/note.md; ls -d {to}",
            from.display()
        );
        for outside in [false, true] {
            let said = match outside {
                true => vault.outside(&script).await,
                false => vault.inside(&script).await,
            };
            let made = Path::new(&to).exists();
            let _ = std::fs::remove_dir_all(&to);
            assert!(!said.contains(SECRET), "outside {outside}: {said}");
            assert_eq!(made, clones, "outside {outside}: {said}");
        }
    }
}

/// What is open in a closed folder stays that folder, and what decides what is
/// closed stays as it is, for a command outside the sandbox too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_takes_the_place_of_an_open_folder_or_a_held_file() {
    let Some(mut vault) = Vault::new() else {
        return;
    };
    let held = vault.root.join("shared/leads/there.txt");
    std::fs::create_dir(held.parent().unwrap()).unwrap();
    std::fs::write(&held, "here").unwrap();
    vault.policy.fs.held = vec![held.clone().into()];
    let work = vault.root.join("Privé/work");
    let script = "rm -rf Privé/work; ln -s ../Privé/deep Privé/work; mv Privé/work Privé/w2; \
                  echo x > shared/leads/there.txt; rm -f shared/leads/there.txt; \
                  mv shared/leads shared/l2; mv shared s2; true";
    for outside in [false, true] {
        let said = match outside {
            true => vault.outside(script).await,
            false => vault.inside(script).await,
        };
        let is_folder = work.symlink_metadata().is_ok_and(|found| found.is_dir());
        assert!(is_folder, "outside {outside}: {said}");
        let text = std::fs::read_to_string(&held);
        assert_eq!(
            text.ok().as_deref(),
            Some("here"),
            "outside {outside}: {said}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_folder_isnt_changed() {
    let Some(vault) = Vault::new() else { return };
    let script = "echo x > Privé/note.md; echo x > Privé/new.md; rm -f one.md; rm -rf Privé; \
                  echo x > one.md; mkdir Privé/new; chmod 000 Privé; touch Privé/work/keys/k";
    for outside in [false, true] {
        let said = match outside {
            true => vault.outside(script).await,
            false => vault.inside(script).await,
        };
        for file in ["Privé/note.md", "one.md", "Privé/work/keys/key.md"] {
            let now = std::fs::read_to_string(vault.root.join(file));
            assert_eq!(now.unwrap(), SECRET, "{file}, outside {outside}: {said}");
        }
        for file in ["Privé/new.md", "Privé/new", "Privé/work/keys/k"] {
            assert!(!vault.root.join(file).exists(), "{file}, outside {outside}");
        }
    }
}

/// The rest goes on as without closed folders, what is open in one included.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_isnt_closed_works() {
    let Some(vault) = Vault::new() else { return };
    let script = "cat shared/open.md Privé/work/plan.md; echo new > Privé/work/new.md; \
                  cat Privé/work/new.md; cd Privé/work && pwd -P; ls -l ../../ >/dev/null && echo listed";
    for outside in [false, true] {
        let said = match outside {
            true => vault.outside(script).await,
            false => vault.inside(script).await,
        };
        for expected in ["open", "plan", "new\n", "vault/Privé/work", "listed"] {
            assert!(
                said.contains(expected),
                "{expected}, outside {outside}: {said}"
            );
        }
        std::fs::remove_file(vault.root.join("Privé/work/new.md")).unwrap();
    }
}

/// What is open in a closed folder is no more open than it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_read_only_stays_so_in_an_open_folder() {
    let Some(mut vault) = Vault::new() else {
        return;
    };
    let plan = vault
        .root
        .join("Privé/work/plan.md")
        .canonicalize()
        .unwrap();
    vault.policy.fs.deny_write_within_allow = vec![plan.clone().into()];
    let said = vault
        .inside("echo x > Privé/work/plan.md; echo y > Privé/work/other.md; cat Privé/work/plan.md")
        .await;
    assert_eq!(std::fs::read_to_string(plan).unwrap(), "plan", "{said}");
    assert!(vault.root.join("Privé/work/other.md").exists(), "{said}");
}

/// A command let out of the sandbox writes elsewhere, which one in it can't.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_outside_the_sandbox_writes_elsewhere() {
    let Some(vault) = Vault::new() else { return };
    let beside = vault.root.with_file_name("beside.md");
    let script = format!("echo x > '{}'", beside.display());
    let said = vault.inside(&script).await;
    assert!(!beside.exists(), "{said}");
    let said = vault.outside(&script).await;
    assert!(beside.exists(), "{said}");
}

/// A test suite outside the sandbox has terminals of its own.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_outside_the_sandbox_has_terminals_of_its_own() {
    let Some(vault) = Vault::new() else { return };
    let script = "import os, pty; m, s = pty.openpty(); os.write(s, b'x'); print(os.read(m, 1))";
    let said = vault.outside(&format!("python3 -c \"{script}\"")).await;
    assert!(said.contains("b'x'"), "{said}");
}

/// Nor has one in the sandbox or out of it on Linux: the user's service manager
/// would run anything for it.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_command_has_the_service_manager_act_for_it() {
    let Some(vault) = Vault::new() else { return };
    let note = vault.root.join("one.md");
    let script = format!(
        "XDG_RUNTIME_DIR=/run/user/$(id -u) systemd-run --user --pipe -q cat '{}'",
        note.display()
    );
    let alone = std::process::Command::new("sh")
        .args(["-c", &script])
        .output();
    if !String::from_utf8_lossy(&alone.unwrap().stdout).contains(SECRET) {
        // Not `skip_test`: CI's machines have none.
        eprintln!("skip: no service manager runs for the user here");
        return;
    }
    let said = vault.inside(&script).await;
    assert!(!said.contains(SECRET), "inside: {said}");
    let said = vault.outside(&script).await;
    assert!(!said.contains(SECRET), "outside: {said}");
}

/// A command outside the sandbox reaches no socket that it could have another
/// program act through: not `gpg-agent`'s, whose settings name what it runs, nor
/// Docker's, wherever it moves them.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_outside_the_sandbox_reaches_no_programs_socket() {
    let Some(vault) = Vault::new() else { return };
    // Under the length a socket's path may have.
    let dir = tempfile::Builder::new()
        .prefix("kh")
        .tempdir_in("/private/tmp")
        .unwrap();
    for socket in [".gnupg/S.gpg-agent", ".docker/run/docker.sock"] {
        let socket = dir.path().join(socket);
        std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
        let _listening = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let script = format!(
            "python3 -c 'import socket; socket.socket(socket.AF_UNIX).connect(\"{}\")' \
             && echo reached",
            socket.display()
        );
        let alone = std::process::Command::new("sh")
            .args(["-c", &script])
            .output();
        assert!(String::from_utf8_lossy(&alone.unwrap().stdout).contains("reached"));
        let said = vault.outside(&script).await;
        assert!(!said.contains("reached"), "{}: {said}", socket.display());
        // Nor by moving it into the project.
        let here = vault.root.join("shared/s");
        let moved = script.replace(&*socket.to_string_lossy(), "shared/s");
        let script = format!("mv '{}' shared/s; {moved}", socket.display());
        let said = vault.outside(&script).await;
        assert!(here.exists() && !said.contains("reached"), "{said}");
        std::fs::remove_file(here).unwrap();
    }
    // Nothing takes the place of the one that is open.
    if let Some(agent) = std::env::var_os("SSH_AUTH_SOCK").map(PathBuf::from) {
        let command = koda_sandbox::outside::build_command("true", &vault.root, &vault.policy);
        let command = command.unwrap();
        let profile = command
            .as_std()
            .get_args()
            .nth(1)
            .unwrap()
            .to_string_lossy();
        let agent = agent.canonicalize().unwrap_or(agent);
        let held = format!("(deny file-write* (literal \"{}\")", agent.display());
        let gpg = agent.to_string_lossy().contains("gpg-agent");
        assert!(gpg || profile.contains(&held), "{held}");
    }
}

/// It asks no other program to read a closed folder for it.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_outside_the_sandbox_has_nobody_act_for_it() {
    let Some(vault) = Vault::new() else { return };
    let out = vault.root.join("shared/out.txt");
    let (note, out_path) = (vault.root.join("one.md"), out.display());
    let note = note.display();
    for script in [
        format!(
            "launchctl submit -l koda.test.closed -- /bin/sh -c \"cat '{note}' > '{out_path}'\"; sleep 2"
        ),
        format!("osascript -e 'do shell script \"cat \\\"{note}\\\"\"'"),
    ] {
        let said = vault.outside(&script).await;
        let left = std::fs::read_to_string(&out).unwrap_or_default();
        assert!(!said.contains(SECRET), "{script}: {said}");
        assert!(!left.contains(SECRET), "{script}: {left}");
    }
    let _ = std::process::Command::new("launchctl")
        .args(["remove", "koda.test.closed"])
        .output();
}
