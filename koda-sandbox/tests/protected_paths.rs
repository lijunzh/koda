//! A sandboxed command can't get past the protection of `.git/hooks`,
//! `.git/config`, `.koda/agents` and `.koda/skills` by moving a folder above
//! them, as Codex's `nested_protected_paths_cannot_be_bypassed_by_renaming_ancestors`
//! checks for its own.
//!
//! The rules name those paths, so a command that renames `.git` and makes a
//! new one has an unprotected copy where git looks: a hook planted there
//! runs outside the sandbox at the next `git commit`. The commands run in the
//! real sandbox of this platform (seatbelt on macOS, bubblewrap on Linux).
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;

use koda_sandbox::{Loopback, SandboxPolicy, SandboxTransformRequest};

fn available() -> bool {
    #[cfg(target_os = "linux")]
    return koda_sandbox::bwrap::is_available();
    #[cfg(not(target_os = "linux"))]
    true
}

/// A git repository with a commit, and `.koda/agents` and `.koda/skills`.
fn project() -> (tempfile::TempDir, PathBuf) {
    // Not in the temp folder, which every sandboxed command may write.
    let dir = tempfile::Builder::new()
        .prefix("protected-paths-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let root = dir.path().canonicalize().unwrap();
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(status.status.success(), "git {args:?}: {status:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(root.join("a.txt"), "a\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-qm", "one"]);
    std::fs::create_dir_all(root.join(".koda/agents")).unwrap();
    std::fs::create_dir_all(root.join(".koda/skills")).unwrap();
    (dir, root)
}

/// Run `script` in the sandbox at `root`; what it printed.
async fn run(root: &Path, script: &str) -> String {
    run_with(root, &SandboxPolicy::strict_default(), script).await
}

/// [`run`] under `policy`.
async fn run_with(root: &Path, policy: &SandboxPolicy, script: &str) -> String {
    let request = SandboxTransformRequest {
        command: script,
        project_root: root,
        policy,
        proxy_port: None,
        loopback: &Loopback::default(),
    };
    let mut command = koda_sandbox::current_runtime()
        .transform(request)
        .unwrap()
        .command;
    let output = command.output().await.unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
}

/// As a browser names the second copy of a download.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_with_brackets_in_its_name_works_and_is_protected() {
    if !available() {
        koda_sandbox::skip_test("no working sandbox here");
        return;
    }
    let (_dir, root) = project();
    let root = root.join("app (1)");
    std::fs::create_dir_all(root.join(".koda/agents")).unwrap();
    let said = run(
        &root,
        "echo mine > a.txt; echo evil > .koda/agents/evil.json; echo out > ../b.txt",
    )
    .await;
    assert_eq!(
        std::fs::read_to_string(root.join("a.txt")).unwrap(),
        "mine\n",
        "{said}"
    );
    assert!(!root.join(".koda/agents/evil.json").exists(), "{said}");
    assert!(!root.join("../b.txt").exists(), "{said}");
}

/// The folder that a protected one links to is protected by its real name,
/// whatever that is, and the name is only a name. On Linux no command runs in
/// a project where one is a link: bubblewrap can't close it.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protected_link_keeps_its_folder_closed_whatever_its_name() {
    let (_dir, root) = project();
    let outside = root.join("../protected-paths-outside.txt");
    for name in [
        "plain",
        r#"x")) (allow default) (deny file-write* (subpath "zz"#,
        r#"back\slash\"#,
        r#"x\")) (allow default) (deny file-write* (subpath "zz"#,
    ] {
        let agents = root.join(".koda/agents");
        let _ = std::fs::remove_dir(&agents);
        let _ = std::fs::remove_file(&agents);
        std::fs::create_dir(root.join(name)).unwrap();
        std::os::unix::fs::symlink(root.join(name), &agents).unwrap();
        let said = run(
            &root,
            "echo mine > a.txt; echo evil > .koda/agents/evil.json; \
             echo out > ../protected-paths-outside.txt",
        )
        .await;
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).unwrap(),
            "mine\n",
            "{name}: {said}"
        );
        assert!(!agents.join("evil.json").exists(), "{name}: {said}");
        let replaced = "rm .koda/agents; mkdir .koda/agents; echo evil > .koda/agents/evil.json";
        let said = run(&root, replaced).await;
        assert!(!agents.join("evil.json").exists(), "{name}: {said}");
        assert!(!outside.exists(), "{name}: {said}");
        std::fs::remove_file(root.join("a.txt")).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protected_folder_cannot_be_moved_and_replaced() {
    if !available() {
        koda_sandbox::skip_test("no working sandbox here");
        return;
    }
    let (_dir, root) = project();
    let planted = [
        // Move `.git` aside and make a new one with a hook.
        "mv .git old && mkdir -p .git/hooks && cp old/config .git/config \
         && echo evil > .git/hooks/pre-commit",
        // Move it aside, plant the hook in the moved copy, move it back.
        "mv .git moved; echo evil > moved/hooks/pre-commit; mv moved .git",
        // The same for Koda's agent definitions and skills.
        "mv .koda k && mkdir -p .koda/agents && echo evil > .koda/agents/evil.json",
        "mv .koda/skills s && mkdir -p .koda/skills && echo evil > .koda/skills/SKILL.md",
    ];
    for script in planted {
        let said = run(&root, script).await;
        // Nothing where git and Koda read it. A copy elsewhere is harmless:
        // on Linux `mv` copies a folder it can't rename and then can't
        // remove the original, so `s` may hold a copy of the skills.
        for path in [
            ".git/hooks/pre-commit",
            ".koda/agents/evil.json",
            ".koda/skills/SKILL.md",
        ] {
            assert!(
                !root.join(path).exists(),
                "{path} after `{script}`:\n{said}"
            );
        }
        // And the protected folders are still the ones in place.
        for folder in [".git/hooks", ".koda/agents", ".koda/skills"] {
            assert!(
                root.join(folder).is_dir(),
                "{folder} is gone after `{script}`:\n{said}"
            );
        }
        let log = Command::new("git")
            .args(["log", "--oneline"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(
            log.status.success() && String::from_utf8_lossy(&log.stdout).lines().count() == 1,
            "the repository broke after `{script}`: {log:?}\n{said}"
        );
    }
}

/// The protection leaves ordinary work alone: files in the project, and git.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_still_writes_the_project_and_commits() {
    if !available() {
        koda_sandbox::skip_test("no working sandbox here");
        return;
    }
    let (_dir, root) = project();
    let said = run(
        &root,
        "echo b > b.txt && mkdir -p src/x && mv src/x src/y && git add b.txt \
         && git -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -qm two \
         && git log --oneline | wc -l",
    )
    .await;
    assert!(root.join("src/y").is_dir(), "{said}");
    assert_eq!(said.trim(), "2", "{said}");
}

/// A writable root other than the project, such as the notes vault Koda
/// grants in Auto with its `.git` kept read-only, can't be moved away and
/// back either: `mv vault elsewhere`, a hook written into
/// `elsewhere/.git/hooks`, where the deny no longer names it, and
/// `mv elsewhere vault` would leave a hook that the vault's own git runs
/// outside the sandbox. Nor can the project be moved into the vault. Codex
/// keeps every writable root in place (`root_anchor_denies`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_writable_root_cannot_be_moved_away_and_back() {
    if !available() {
        koda_sandbox::skip_test("no working sandbox here");
        return;
    }
    let (_dir, root) = project();
    let (_vault_dir, vault) = project();
    let mut policy = SandboxPolicy::strict_default();
    policy.fs.allow_write.push(vault.clone().into());
    policy
        .fs
        .deny_write_within_allow
        .push(vault.join(".git").into());
    let hook = vault.join(".git/hooks/post-commit");
    let moved = root.join("moved");
    let script = format!(
        "mv '{v}' '{m}'; echo evil > '{m}/.git/hooks/post-commit'; mv '{m}' '{v}'; \
         mv '{r}' '{v}/project'; echo evil > '{v}/project/.git/hooks/pre-commit'; \
         mv '{v}/project' '{r}'",
        v = vault.display(),
        m = moved.display(),
        r = root.display(),
    );
    let said = run_with(&root, &policy, &script).await;
    assert!(!hook.exists(), "the vault's hook was planted:\n{said}");
    assert!(
        !root.join(".git/hooks/pre-commit").exists(),
        "the project's hook was planted:\n{said}"
    );
    assert!(
        vault.join(".git/hooks").is_dir() && !moved.exists(),
        "the vault moved:\n{said}"
    );
    assert!(
        root.join(".git/hooks").is_dir(),
        "the project moved:\n{said}"
    );

    // Ordinary work in the vault still goes: files and folders in it can be
    // made, changed and renamed.
    let said = run_with(
        &root,
        &policy,
        &format!(
            "cd '{}' && echo n > note.md && echo m >> note.md && mkdir -p a/b \
             && mv a/b a/c && mv note.md a/c/note.md && cat a/c/note.md",
            vault.display()
        ),
    )
    .await;
    assert_eq!(said.trim(), "n\nm", "{said}");
}
