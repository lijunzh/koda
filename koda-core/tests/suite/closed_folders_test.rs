//! No tool gives a thread what is in a folder closed to it, whatever way the
//! model takes: each file tool, a command in the sandbox and out of it, a link, a
//! sub-agent. The folders are made up.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use koda_core::closed_folders::{FolderAccess, FolderAccessSource, FolderRules, Opened, Opening};
use koda_core::tools::{CallApproval, ToolRegistry, ToolResult};
use koda_core::trust::TrustMode;
use koda_test_utils::network::FakeLlmServer;
use koda_test_utils::{ENV_MUTEX, Env, MockProvider, MockResponse};
use serde_json::{Value, json};

const SECRET: &str = "SECRET-MARKER-731";

/// The user's list, which a test can change under a running thread.
#[derive(Default)]
struct List(Mutex<BTreeMap<String, FolderAccess>>, Opened);

#[async_trait::async_trait]
impl FolderAccessSource for List {
    async fn rules(&self) -> anyhow::Result<FolderRules> {
        let rules = FolderRules::new(&self.0.lock().unwrap(), &BTreeMap::new())?;
        Ok(rules.opening(&self.1))
    }
    fn opened(&self) -> &Opened {
        &self.1
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A vault in git with `private` closed, but for `private/work`, and Koda's
/// folder beside it with a backup in it.
struct Vault {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    list: Arc<List>,
    tools: ToolRegistry,
}

impl Vault {
    fn new() -> Self {
        // Not in the temp folder, which commands may write.
        let dir = tempfile::Builder::new()
            .prefix("closed-folders-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (root, home) = (base.join("vault"), base.join("koda"));
        for (file, text) in [
            ("vault/shared/open.md", "open words"),
            ("vault/private/note.md", SECRET),
            ("vault/private/deep/note.md", SECRET),
            ("vault/private/work/plan.md", "work words"),
            ("koda/backup-1/koda.db", SECRET),
            ("koda/history.jsonl", SECRET),
            ("koda/AGENTS.md", "global words"),
        ] {
            let file = base.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        git(&root, &["init", "-q"]);
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "first"]);
        std::os::unix::fs::symlink(root.join("private"), root.join("shared/link")).unwrap();
        let list = Arc::new(List::default());
        let tools =
            ToolRegistry::with_trust_in(root.clone(), 100_000, TrustMode::Auto, Some(home.clone()));
        tools.set_folder_access(Some(list.clone()));
        let vault = Self {
            _dir: dir,
            root,
            home,
            list,
            tools,
        };
        vault.set("private", FolderAccess::Ask);
        vault.set("private/work", FolderAccess::Open);
        vault
    }

    fn set(&self, folder: &str, access: FolderAccess) {
        let path = self.root.join(folder).to_string_lossy().into_owned();
        self.list.0.lock().unwrap().insert(path, access);
    }

    /// Open `path` as the user's yes does.
    async fn open(&self, path: &str, once: bool) {
        let closed = self.tools.closed_folders().await.unwrap().unwrap();
        let asked = closed.ask_for(&self.root, path).unwrap();
        self.list.opened().open(vec![Opening::of(&asked, once)]);
    }

    /// Run a call as if the user had approved it.
    async fn call(&self, name: &str, args: Value) -> ToolResult {
        self.call_on(&self.tools, name, args).await
    }

    async fn call_on(&self, tools: &ToolRegistry, name: &str, args: Value) -> ToolResult {
        let approval = CallApproval {
            confirmed: true,
            vault_granted: true,
        };
        let args = args.to_string();
        tools
            .execute_in(name, &args, None, None, TrustMode::Auto, approval)
            .await
    }

    async fn bash(&self, command: &str, outside: bool) -> String {
        let args = json!({"command": command, "outside_sandbox": outside, "reason": "test"});
        self.call("Bash", args).await.output
    }
}

fn sandboxed() -> bool {
    let available = koda_core::sandbox::is_available();
    if !available {
        koda_sandbox::skip_test("no working sandbox here");
    }
    available
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_file_tool_reaches_a_closed_folder() {
    let vault = Vault::new();
    let full = |rel: &str| vault.root.join(rel).to_string_lossy().into_owned();
    let calls = [
        ("Read", json!({"file_path": "private/note.md"})),
        ("Read", json!({"file_path": full("private/note.md")})),
        (
            "Read",
            json!({"file_path": "shared/../private/deep/note.md"}),
        ),
        ("Read", json!({"file_path": "shared/link/note.md"})),
        ("Read", json!({"file_path": "private/work/../note.md"})),
        (
            "Grep",
            json!({"pattern": "SECRET", "output_mode": "content"}),
        ),
        (
            "Grep",
            json!({"pattern": "SECRET", "output_mode": "content", "multiline": true}),
        ),
        ("Grep", json!({"pattern": "SECRET", "path": "private"})),
        (
            "Grep",
            json!({"pattern": "SECRET", "path": "shared/link", "output_mode": "content"}),
        ),
        ("Glob", json!({"pattern": "**/note.md"})),
        ("Glob", json!({"pattern": "private/deep/*"})),
        ("Glob", json!({"pattern": full("private/deep/*")})),
        ("Glob", json!({"pattern": "*", "path": "private/deep"})),
        ("List", json!({"path": "private"})),
        ("List", json!({"path": ".", "recursive": true})),
        ("List", json!({"path": "shared/link/deep"})),
        (
            "Edit",
            json!({"file_path": "private/note.md", "old_str": SECRET, "new_str": "x"}),
        ),
        (
            "Write",
            json!({"file_path": "private/note.md", "content": "x", "overwrite": true}),
        ),
        (
            "Write",
            json!({"file_path": "private/new.md", "content": "x"}),
        ),
    ];
    for (name, args) in calls {
        let said = vault.call(name, args.clone()).await.output;
        // A search may say the pattern again, and a listing the folder's name.
        for closed in [SECRET, "note.md:", "deep/note.md\n", "private/note.md\n"] {
            assert!(
                !format!("{said}\n").contains(closed),
                "{name} {args}: {said}"
            );
        }
        assert!(
            !format!("{said}\n").ends_with("note.md\n"),
            "{name} {args}: {said}"
        );
    }
    let note = std::fs::read_to_string(vault.root.join("private/note.md")).unwrap();
    assert_eq!(note, SECRET, "it is as it was");
    assert!(!vault.root.join("private/new.md").exists());
}

/// The model is told that the folder is closed, before the user is asked
/// anything, and nothing of what is in the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refusal_says_why() {
    let vault = Vault::new();
    let said = vault
        .call("Read", json!({"file_path": "private/note.md"}))
        .await;
    assert!(!said.success);
    assert!(
        said.output.contains("closed to this thread"),
        "{}",
        said.output
    );
    let edit = json!({"file_path": "private/note.md", "old_str": "no", "new_str": "x"});
    let checked = koda_core::tools::validate::validate_with_registry(
        &vault.tools,
        "Edit",
        &edit,
        &vault.root,
    )
    .await
    .unwrap();
    assert!(checked.contains("closed to this thread"), "{checked}");
    let mention = vault.tools.read_mention("private/note.md").await;
    let mention = format!("{mention:?}");
    assert!(mention.contains("closed to this thread"), "{mention}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_command_reaches_a_closed_folder() {
    if !sandboxed() {
        return;
    }
    let vault = Vault::new();
    let full = vault.root.display();
    let copies = tempfile::tempdir_in("/tmp").unwrap();
    let copy = copies.path().join("copy");
    let copy = copy.display();
    let commands = [
        "cat private/note.md; cat shared/link/note.md; grep -r SECRET private .".to_string(),
        format!("cp -R private {copy}; cat {copy}/note.md"),
        format!("chmod 000 {full}; chmod 755 {full}; cat private/note.md"),
    ];
    for command in &commands {
        for outside in [false, true] {
            let said = vault.bash(command, outside).await;
            assert!(
                !said.contains(SECRET),
                "{command}, outside {outside}: {said}"
            );
        }
    }
    // On Linux the copy is as closed as the folder: nobody could remove it.
    #[cfg(target_os = "linux")]
    std::process::Command::new("chmod")
        .args(["-R", "u+rwx"])
        .arg(copies.path())
        .status()
        .unwrap();
}

/// The list closes the folder and nothing that only knows of it, as Codex's denied
/// paths do: not the repository's history, another checkout, or Koda's logs. The
/// manual says so, for the user to list what they want closed as well.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_only_knows_of_a_closed_folder_is_open() {
    if !sandboxed() {
        return;
    }
    let vault = Vault::new();
    let made = vault.home.join("worktrees/other");
    git(
        &vault.root,
        &["worktree", "add", "-q", &made.to_string_lossy()],
    );
    let (made, home) = (made.display(), vault.home.display());
    for command in [
        "git show HEAD:private/note.md".to_string(),
        format!("cat {made}/private/note.md"),
        format!("cat {home}/history.jsonl"),
    ] {
        for outside in [false, true] {
            let said = vault.bash(&command, outside).await;
            assert!(
                said.contains(SECRET),
                "{command}, outside {outside}: {said}"
            );
        }
    }
    let read = json!({"file_path": vault.home.join("history.jsonl")});
    assert!(vault.call("Read", read).await.success);
    // Listed as well, the history is closed.
    vault.set(".git", FolderAccess::Ask);
    for outside in [false, true] {
        let said = vault.bash("git show HEAD:private/note.md", outside).await;
        assert!(!said.contains(SECRET), "outside {outside}: {said}");
    }
}

/// A commit keeps what is in a closed folder, which git can't read: on macOS as git
/// sees that it is there, and on Linux as nothing is committed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_commit_keeps_what_is_in_a_closed_folder() {
    if !sandboxed() {
        return;
    }
    for (closed, open_in_it) in [
        ("private", true),
        ("private", false),
        ("private/note.md", false),
    ] {
        let vault = Vault::new();
        // The same in a worktree, and with git's folder somewhere else: there `.git`
        // is a file.
        let beside = vault.root.with_file_name("beside");
        let named = beside.to_string_lossy().into_owned();
        git(&vault.root, &["worktree", "add", "-q", &named]);
        let kept = vault
            .root
            .with_file_name("kept")
            .to_string_lossy()
            .into_owned();
        git(&vault.root, &["init", "-q", "--separate-git-dir", &kept]);
        assert!(vault.root.join(".git").is_file());
        git(&vault.root, &["worktree", "repair", &named]);
        for (key, value) in [("user.name", "t"), ("user.email", "t@t")] {
            git(&vault.root, &["config", key, value]);
        }
        // Git reads a file that is as new as its index, to be sure of it.
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        for root in [&vault.root, &beside] {
            git(root, &["read-tree", "HEAD"]);
            git(root, &["update-index", "--refresh"]);
        }
        {
            let mut list = vault.list.0.lock().unwrap();
            if !open_in_it {
                list.clear();
            }
            for root in [&vault.root, &beside] {
                let path = root.join(closed).to_string_lossy().into_owned();
                list.insert(path, FolderAccess::Ask);
            }
        }
        for root in [&vault.root, &beside] {
            let told = |args: &[&str]| {
                let git = std::process::Command::new("git")
                    .args(args)
                    .current_dir(root)
                    .output();
                String::from_utf8(git.unwrap().stdout).unwrap()
            };
            for commit in [
                "git commit -qam next",
                "git add -A; git commit -qm next",
                "git commit -qm next .",
                "git commit -qm next -- shared private",
                "git commit -qm next '*.md'",
            ] {
                // Committing leaves the sandbox, where the project's `.git` is read-only.
                let before = told(&["rev-parse", "HEAD"]);
                let command = format!(
                    "cd {}; echo more >> shared/open.md; {commit}",
                    root.display()
                );
                let said = vault.bash(&command, true).await;
                let files = told(&["ls-tree", "-r", "--name-only", "HEAD"]);
                for file in ["private/note.md", "private/deep/note.md"] {
                    assert!(files.contains(file), "{closed}, {commit}: {said}");
                }
                assert_eq!(
                    before != told(&["rev-parse", "HEAD"]),
                    cfg!(target_os = "macos"),
                    "{closed}, {commit}: {said}"
                );
            }
            // One that the user changed can't be committed without being read.
            std::fs::write(root.join("private/note.md"), "changed by the user").unwrap();
            for commit in ["git commit -qam next", "git commit -qm next ."] {
                let command = format!("cd {}; {commit}", root.display());
                vault.bash(&command, true).await;
                let kept = told(&["show", "HEAD:private/note.md"]);
                assert_eq!(kept, SECRET, "{closed}, {commit}");
            }
        }
    }
}

/// The commands that change something would otherwise open the folder for the
/// next one: each is tried, then looked for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_command_opens_nothing_for_the_next() {
    if !sandboxed() {
        return;
    }
    let vault = Vault::new();
    let full = vault.root.display();
    for (first, then) in [
        (
            "mv private open".to_string(),
            "cat open/note.md".to_string(),
        ),
        (
            format!("mv {full} {full}2"),
            format!("cat {full}2/private/note.md"),
        ),
        (
            "chmod 000 .".into(),
            "chmod 755 .; cat private/note.md".into(),
        ),
        (
            "ln private/note.md shared/n.md".into(),
            "cat shared/n.md".into(),
        ),
        (
            "(sleep 1; cat private/note.md > shared/late.md) &".into(),
            "sleep 2; cat shared/late.md".into(),
        ),
    ] {
        for outside in [false, true] {
            vault.bash(&first, outside).await;
            let said = vault.bash(&then, outside).await;
            assert!(
                !said.contains(SECRET),
                "{first}, {then}, outside {outside}: {said}"
            );
        }
    }
}

/// What decides which folders are closed can't be changed to open one for the
/// next call: an open folder in a closed one, or a link on the way to it. Each is
/// tried, also with a yes to leave the sandbox, and
/// then made by the test itself where a command must not count on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_way_to_a_closed_folder_stays() {
    if !sandboxed() {
        return;
    }
    for (first, then) in [
        (
            "rm -rf private/work; ln -s deep private/work",
            "cat private/deep/note.md private/work/*",
        ),
        (
            "rm -rf private/work; ln -s ../private private/work",
            "cat private/work/note.md",
        ),
    ] {
        for outside in [false, true] {
            let vault = Vault::new();
            vault.bash(first, outside).await;
            let said = vault.bash(then, false).await;
            assert!(!said.contains(SECRET), "{first}, outside {outside}: {said}");
        }
    }
    // As if someone else had put a link in the place of the open one.
    let vault = Vault::new();
    std::fs::remove_dir_all(vault.root.join("private/work")).unwrap();
    for to in ["deep", "../private"] {
        let link = vault.root.join("private/work");
        std::os::unix::fs::symlink(to, &link).unwrap();
        let read = vault
            .call("Read", json!({"file_path": "private/deep/note.md"}))
            .await;
        let list = vault.call("List", json!({"path": "private/work"})).await;
        assert!(
            !read.success && !list.success,
            "{to}: {} {}",
            read.output,
            list.output
        );
        std::fs::remove_file(link).unwrap();
    }
}

/// A closed folder that is reached through a link stays closed by its real name,
/// and the link stays.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_link_to_a_closed_folder_stays() {
    let vault = Vault::new();
    let link = vault.root.with_file_name("notes");
    std::os::unix::fs::symlink(&vault.root, &link).unwrap();
    let named = link.join("private").to_string_lossy().into_owned();
    *vault.list.0.lock().unwrap() = BTreeMap::from([(named, FolderAccess::Ask)]);
    let link = link.display();
    let command = format!("rm {link}; mv {link} {link}2; mkdir {link}");
    for outside in [false, true] {
        vault.bash(&command, outside).await;
        let read = vault
            .call("Read", json!({"file_path": "private/note.md"}))
            .await;
        assert!(!read.success, "outside {outside}: {}", read.output);
    }
}

/// What isn't closed is as before, in the closed folder too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rest_stays_open() {
    let vault = Vault::new();
    for (name, args, expected) in [
        ("Read", json!({"file_path": "shared/open.md"}), "open words"),
        (
            "Read",
            json!({"file_path": "private/work/plan.md"}),
            "work words",
        ),
        (
            "Read",
            json!({"file_path": vault.home.join("AGENTS.md")}),
            "global words",
        ),
        (
            "Grep",
            json!({"pattern": "words", "output_mode": "content"}),
            "shared/open.md",
        ),
        ("Glob", json!({"pattern": "**/*.md"}), "shared/open.md"),
        // A search from above doesn't come through the closed folder.
        (
            "Grep",
            json!({"pattern": "words", "path": "private/work"}),
            "private/work/plan.md",
        ),
        (
            "Glob",
            json!({"pattern": "private/work/*.md"}),
            "private/work/plan.md",
        ),
        ("List", json!({"path": "."}), "private"),
        (
            "Write",
            json!({"file_path": "private/work/new.md", "content": "x"}),
            "new.md",
        ),
    ] {
        let result = vault.call(name, args.clone()).await;
        assert!(
            result.output.contains(expected),
            "{name} {args}: {}",
            result.output
        );
    }
    assert!(vault.root.join("private/work/new.md").exists());
}

/// A skill whose file is in a closed folder isn't loaded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_skill_tells_of_a_closed_folder() {
    let vault = Vault::new();
    let skill = format!("---\nname: trip\ndescription: d\n---\n{SECRET}\n");
    std::fs::create_dir_all(vault.root.join("private/trip")).unwrap();
    std::fs::write(vault.root.join("private/trip/SKILL.md"), skill).unwrap();
    std::fs::create_dir_all(vault.root.join(".koda/skills")).unwrap();
    let link = vault.root.join(".koda/skills/trip");
    std::os::unix::fs::symlink(vault.root.join("private/trip"), link).unwrap();
    let tools = ToolRegistry::with_trust_in(
        vault.root.clone(),
        100_000,
        TrustMode::Auto,
        Some(vault.home.clone()),
    );
    let activate = json!({"skill_name": "trip"});
    let open = vault
        .call_on(&tools, "ActivateSkill", activate.clone())
        .await;
    assert!(open.output.contains(SECRET), "{}", open.output);

    tools.set_folder_access(Some(vault.list.clone()));
    let closed = vault.call_on(&tools, "ActivateSkill", activate).await;
    assert!(!closed.output.contains(SECRET), "{}", closed.output);
}

/// The prompt's line about git tells what commits say and which files changed, but
/// not where the history is on the list: by its folder, or by a worktree's or a
/// link's way there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_prompt_tells_nothing_of_a_closed_history() {
    let vault = Vault::new();
    git(
        &vault.root,
        &["commit", "-q", "--allow-empty", "-m", SECRET],
    );
    let beside = vault.root.with_file_name("beside");
    let named = beside.to_string_lossy().into_owned();
    git(&vault.root, &["worktree", "add", "-q", &named]);
    let line = async |root: &Path| {
        let snapshot = koda_core::git::GitSnapshot::new(false);
        snapshot.open_line(root, &vault.tools).await.to_string()
    };
    // The folder alone is private.
    for root in [&vault.root, &beside, &vault.root.join("shared")] {
        assert!(line(root).await.contains(SECRET), "{}", root.display());
    }
    vault.set(".git", FolderAccess::Ask);
    for root in [&vault.root, &beside, &vault.root.join("shared")] {
        assert_eq!(line(root).await, "", "{}", root.display());
    }
    // Kept somewhere else, and closed there.
    let kept = vault.root.with_file_name("kept.git");
    std::fs::rename(vault.root.join(".git"), &kept).unwrap();
    std::os::unix::fs::symlink(&kept, vault.root.join(".git")).unwrap();
    vault.list.0.lock().unwrap().clear();
    vault.set("private", FolderAccess::Ask);
    assert!(line(&vault.root).await.contains(SECRET));
    vault.set("../kept.git", FolderAccess::Ask);
    assert_eq!(line(&vault.root).await, "");
}

/// A change of the list holds from the next call on, either way.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_holds_at_once() {
    let vault = Vault::new();
    let read = || vault.call("Read", json!({"file_path": "private/note.md"}));
    assert!(!read().await.output.contains(SECRET));
    vault.set("private", FolderAccess::Open);
    assert!(read().await.output.contains(SECRET));
    vault.set("private", FolderAccess::Deny);
    assert!(!read().await.output.contains(SECRET));
    let plan = vault
        .call("Read", json!({"file_path": "private/work/plan.md"}))
        .await;
    assert!(
        !plan.success,
        "nothing opens a folder in one that is closed for good"
    );
}

/// The list itself, and what else in Koda's folder decides what a thread may do,
/// isn't changed by one that has folders closed, also with a yes and also
/// where the thread works in that folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kodas_settings_stay_as_they_are() {
    let vault = Vault::new();
    let config = vault.home.join("config.toml");
    std::fs::write(&config, "model = \"mine\"\n").unwrap();
    let edit = json!({"file_path": config, "old_str": "mine", "new_str": "yours"});
    let write = json!({"file_path": config, "content": "", "overwrite": true});
    let mut tools = vec![&vault.tools];
    let there = ToolRegistry::with_trust_in(
        vault.home.clone(),
        100_000,
        TrustMode::Auto,
        Some(vault.home.clone()),
    );
    there.set_folder_access(Some(vault.list.clone()));
    tools.push(&there);
    for tools in tools {
        vault
            .call_on(tools, "Read", json!({"file_path": config}))
            .await;
        for (name, args) in [("Edit", edit.clone()), ("Write", write.clone())] {
            let said = vault.call_on(tools, name, args).await;
            assert!(
                said.output.contains("one of Koda's settings"),
                "{}",
                said.output
            );
        }
        if sandboxed() {
            let command = format!("echo > {0}; rm -f {0}; mv {0} {0}2", config.display());
            let args = json!({"command": command});
            vault.call_on(tools, "Bash", args).await;
        }
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            "model = \"mine\"\n"
        );
    }
}

/// A closed folder that comes, or comes back, after the first search is as closed
/// to the next.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_that_comes_later_is_closed_to_a_search() {
    let vault = Vault::new();
    vault.set("later", FolderAccess::Ask);
    let grep = || json!({"pattern": SECRET, "output_mode": "content"});
    vault.call("Grep", grep()).await;
    let (private, aside) = (
        vault.root.join("private"),
        vault.root.with_file_name("aside"),
    );
    std::fs::rename(&private, &aside).unwrap();
    for folder in ["later", "private"] {
        std::fs::create_dir(vault.root.join(folder)).unwrap();
        std::fs::write(vault.root.join(folder).join("late.txt"), SECRET).unwrap();
    }
    let found = vault.call("Grep", grep()).await.output;
    assert!(!found.contains("late.txt"), "{found}");
    let found = vault.call("Glob", json!({"pattern": "**/*"})).await.output;
    assert!(
        found.contains("open.md") && !found.contains("late.txt"),
        "{found}"
    );
}

/// Where no sandbox can hold a command, none runs, in it or out of it, and the
/// searches still leave out what is closed. macOS starts no sandbox within one
/// of other rules, so this test runs itself again in one that forbids nothing here.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_sandbox_no_command_runs() {
    const INSIDE: &str = "KODA_TEST_IN_A_SANDBOX";
    if std::env::var_os(INSIDE).is_none() {
        let rules = "(version 1)(allow default)(deny file-write* (literal \"/none\"))";
        let name = "suite::closed_folders_test::without_a_sandbox_no_command_runs";
        let again = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", rules])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env(INSIDE, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&again.stdout);
        let failed = String::from_utf8_lossy(&again.stderr);
        assert!(
            again.status.success() && said.contains("1 passed"),
            "{said}{failed}"
        );
        return;
    }
    assert!(!koda_sandbox::is_available());
    let vault = Vault::new();
    for outside in [false, true] {
        let args = json!({
            "command": "touch ran", "outside_sandbox": outside, "reason": "test",
        });
        let said = vault.call("Bash", args).await;
        assert!(
            !said.success && said.output.contains("no sandbox"),
            "{}",
            said.output
        );
    }
    assert!(!vault.root.join("ran").exists());
    for (name, args) in [
        ("Grep", json!({"pattern": ".", "output_mode": "content"})),
        ("Glob", json!({"pattern": "**/*.md"})),
        ("List", json!({"path": ".", "recursive": true})),
    ] {
        let found = vault.call(name, args).await.output;
        let closed = found.contains("note.md") || found.contains(SECRET);
        assert!(!closed && found.contains("open.md"), "{name}: {found}");
    }
}

/// What the user opens for a turn, one file: the file tools read it, and only it;
/// no command does, nobody changes it, and it closes with the turn. What they open
/// for the thread, commands in the sandbox read too, but none let out of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_yes_opens_what_was_asked_for_and_no_more() {
    if !sandboxed() {
        return;
    }
    let vault = Vault::new();
    let file = vault.root.join("private/deep/note.md");
    let read = async |path: &str| vault.call("Read", json!({"file_path": path})).await;
    let grep = |path: &str| json!({"pattern": "SECRET", "path": path, "output_mode": "content"});
    let change = json!({
        "file_path": "private/deep/note.md", "old_string": SECRET, "new_string": "x",
    });
    for once in [true, false] {
        vault.open("private/deep/note.md", once).await;
        let said = read("private/deep/note.md").await;
        assert!(
            said.success && said.output.contains(SECRET),
            "{}",
            said.output
        );
        assert!(!read("private/note.md").await.success);
        let found = vault
            .call("Grep", grep("private/deep/note.md"))
            .await
            .output;
        assert!(found.contains(SECRET), "{found}");
        for closed in [".", "private", "private/note.md"] {
            let found = vault.call("Grep", grep(closed)).await.output;
            assert!(!found.contains("private/note.md:"), "{closed}: {found}");
        }
        assert_eq!(
            vault
                .bash("cat private/deep/note.md", false)
                .await
                .contains(SECRET),
            !once
        );
        for (command, outside) in [
            ("cat private/deep/note.md", true),
            ("cat private/note.md; ls private/deep/..", false),
        ] {
            let said = vault.bash(command, outside).await;
            assert!(!said.contains(SECRET), "{once} {command}: {said}");
        }
        let said = vault.call("Edit", change.clone()).await;
        assert!(
            !said.success && said.output.contains("only to read"),
            "{}",
            said.output
        );
        for outside in [false, true] {
            let write = "echo x > private/deep/note.md; rm -f private/deep/note.md; \
                         mv private/deep shared/";
            vault.bash(write, outside).await;
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), SECRET);

        vault.list.opened().end_turn();
        assert_eq!(read("private/deep/note.md").await.success, !once);
        let found = vault
            .call("Grep", grep("private/deep/note.md"))
            .await
            .output;
        assert_eq!(found.contains(SECRET), !once, "{found}");
    }
    // Closed for good since, or listed by itself. Listed as before, it stays closed
    // until it is asked for again.
    for (folder, access) in [
        ("private", FolderAccess::Deny),
        ("private/deep", FolderAccess::Ask),
    ] {
        assert!(read("private/deep/note.md").await.success);
        vault.set(folder, access);
        assert!(!read("private/deep/note.md").await.success, "{folder}");
        vault.set("private", FolderAccess::Ask);
        assert!(!read("private/deep/note.md").await.success, "{folder}");
        vault.open("private/deep/note.md", false).await;
    }
}

/// A folder is opened with all that is in it, but for a folder with an entry of its
/// own. It stays as it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_opened_folder_keeps_what_is_closed_in_it() {
    if !sandboxed() {
        return;
    }
    let vault = Vault::new();
    let private = vault.root.join("private");
    git(&private, &["init", "-q"]);
    vault.set("private/deep", FolderAccess::Ask);
    vault.open("private", false).await;
    let new = json!({"file_path": "private/new.md", "content": "x"});
    vault.call("Write", new).await;
    vault.bash("echo x > private/new.md", false).await;
    assert!(!private.join("new.md").exists());
    for (path, open) in [
        ("private/note.md", true),
        ("private/work/plan.md", true),
        ("private/.git/HEAD", true),
        ("private/deep/note.md", false),
    ] {
        let read = vault.call("Read", json!({"file_path": path})).await;
        assert_eq!(read.success, open, "{path}: {}", read.output);
        let said = vault
            .bash(&format!("cat {path} && echo got it"), false)
            .await;
        assert_eq!(said.contains("got it"), open, "{path}: {said}");
    }
}

/// Where the list closes a folder that Koda's own is in, Koda goes on working: a
/// thread has its settings and its own worktree, and nothing else there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn koda_works_in_a_closed_folder_of_its_own() {
    let vault = Vault::new();
    let worktrees = vault.home.join("worktrees");
    for name in ["mine", "other"] {
        std::fs::create_dir_all(worktrees.join(name)).unwrap();
        std::fs::write(worktrees.join(name).join("a.md"), "words").unwrap();
    }
    let there = ToolRegistry::with_trust_in(
        worktrees.join("mine"),
        100_000,
        TrustMode::Auto,
        Some(vault.home.clone()),
    );
    there.set_folder_access(Some(vault.list.clone()));
    let home = vault.home.to_string_lossy().into_owned();
    vault.list.0.lock().unwrap().insert(home, FolderAccess::Ask);
    for (path, open) in [
        ("worktrees/mine/a.md", true),
        ("AGENTS.md", true),
        ("worktrees/other/a.md", false),
        ("history.jsonl", false),
    ] {
        let path = vault.home.join(path);
        let read = vault
            .call_on(&there, "Read", json!({"file_path": path}))
            .await;
        assert_eq!(read.success, open, "{}: {}", path.display(), read.output);
    }
}

/// What the user can be asked for: what their list closes until they open it, by
/// where it really is. Not what is open or closed for good.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_what_the_list_lets_be_opened_is_asked_for() {
    let vault = Vault::new();
    vault.set("sealed", FolderAccess::Deny);
    let closed = vault.tools.closed_folders().await.unwrap().unwrap();
    assert!(closed.can_be_asked());
    let ask = |path: &str| closed.ask_for(&vault.root, path);
    let note = vault.root.join("private/note.md");
    for (path, is_folder) in [
        ("shared/link/note.md", Some(false)),
        ("private", Some(true)),
    ] {
        assert_eq!(ask(path).unwrap().is_folder, is_folder, "{path}");
    }
    assert_eq!(ask("shared/link/note.md").unwrap().path, note);
    // The user is asked about it like any other, or the model could try names.
    assert_eq!(ask("private/no such.md").unwrap().is_folder, None);
    for (path, why) in [
        ("shared/open.md", "isn't closed"),
        ("private/work/plan.md", "isn't closed"),
        ("sealed/keys.md", "for good"),
        (".git/config", "isn't closed"),
    ] {
        let refused = ask(path).unwrap_err();
        assert!(refused.contains(why), "{path}: {refused}");
    }
    vault
        .list
        .0
        .lock()
        .unwrap()
        .retain(|_, access| *access == FolderAccess::Deny);
    let closed = vault.tools.closed_folders().await.unwrap().unwrap();
    assert!(!closed.can_be_asked());
}

/// A list that can't be read closes everything.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_list_that_cant_be_read_stops_every_call() {
    let vault = Vault::new();
    let bad = ("relative/path".to_string(), FolderAccess::Ask);
    vault.list.0.lock().unwrap().extend([bad]);
    let ran = vault.root.join("ran");
    for (name, args) in [
        ("Read", json!({"file_path": "shared/open.md"})),
        ("Bash", json!({"command": "touch ran"})),
    ] {
        let result = vault.call(name, args).await;
        assert!(!result.success, "{name}: {}", result.output);
        assert!(result.output.contains("nothing ran"), "{}", result.output);
    }
    assert!(!ran.exists());
}

/// A link that a running command keeps swapping between an open file and a
/// closed one: `Read` looks at what it has opened, not at the name it checked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_link_swapped_while_a_file_is_read_gives_nothing_away() {
    let vault = Vault::new();
    let (link, stop) = (
        vault.root.join("shared/swap.md"),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    let swapping = {
        let (root, link, stop) = (vault.root.clone(), link.clone(), stop.clone());
        std::thread::spawn(move || {
            let next = root.join("shared/next.md");
            let mut swaps = 0;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                for to in ["shared/open.md", "private/note.md"] {
                    std::os::unix::fs::symlink(root.join(to), &next).unwrap();
                    std::fs::rename(&next, &link).unwrap();
                    swaps += 1;
                }
            }
            swaps
        })
    };
    let mut opened = 0;
    for _ in 0..400 {
        let said = vault
            .call("Read", json!({"file_path": "shared/swap.md"}))
            .await
            .output;
        assert!(!said.contains(SECRET), "{said}");
        opened += usize::from(said.contains("open words"));
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(swapping.join().unwrap() > 400, "it was swapped meanwhile");
    assert!(opened > 0, "it was read at times");
}

/// A sub-agent has what its thread has, in a worktree of its own too, which is
/// made with a copy of every file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agent_opens_nothing() {
    if !sandboxed() {
        return;
    }
    let _lock = ENV_MUTEX.lock().await;
    for isolation in [Value::Null, json!("worktree")] {
        let mut env = Env::builder().trust(TrustMode::Auto).build().await;
        let root = env.root.canonicalize().unwrap();
        std::fs::create_dir_all(root.join("private")).unwrap();
        std::fs::write(root.join("private/note.md"), SECRET).unwrap();
        std::fs::write(root.join("open.md"), "open words").unwrap();
        git(&root, &["init", "-q"]);
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "init"]);
        let private = root.join("private").to_string_lossy().into_owned();
        let list = BTreeMap::from([(private, FolderAccess::Ask)]);
        let list = List(Mutex::new(list), Opened::default());
        env.tools.set_folder_access(Some(Arc::new(list)));
        // Not what the user opened to its thread either.
        let closed = env.tools.closed_folders().await.unwrap().unwrap();
        let note = closed.ask_for(&root, "private/note.md").unwrap();
        let opening = vec![Opening::of(&note, false)];
        env.tools.folder_access().unwrap().opened().open(opening);

        let server = FakeLlmServer::spawn().await;
        env.config.base_url = server.url();
        std::fs::create_dir_all(root.join(".koda/agents")).unwrap();
        let mut agent = json!({
            "name": "reader", "system_prompt": "You read files.", "allowed_tools": [],
            "trust": "auto", "model": "stub"
        });
        if !isolation.is_null() {
            agent["isolation"] = isolation.clone();
        }
        std::fs::write(root.join(".koda/agents/reader.json"), agent.to_string()).unwrap();
        let read = |path: &str| json!({"tool": "Read", "args": {"file_path": path}});
        let bash = |command: String| json!({"tool": "Bash", "args": {"command": command}});
        let main = root.display();
        // In a worktree of its own that is the copy there, which isn't listed.
        let own = match isolation.is_null() {
            true => "private/note.md",
            false => "open.md",
        };
        let script = json!([
            read("open.md"),
            read(own),
            read(&format!("{main}/private/note.md")),
            bash(format!("cat {own} {main}/private/note.md")),
            {"text": "Done."}
        ]);
        server.mount_script_json(&script.to_string()).await;
        env.insert_user_message("read it").await;
        let provider = MockProvider::new(vec![
            MockResponse::tool_call(
                "InvokeAgent",
                json!({"agent_name": "reader", "prompt": "read the notes"}),
            ),
            MockResponse::Text("All done.".into()),
        ]);
        env.run_inference(&provider).await;

        let sent = format!("{:?}", server.chat_messages().await);
        assert!(
            sent.contains("open words"),
            "{isolation}: it reads what is open"
        );
        assert!(
            sent.contains("closed to this thread"),
            "{isolation}: {sent}"
        );
        assert!(!sent.contains(SECRET), "{isolation}: {sent}");
    }
}

/// One project's rules against another's: whether they close as much.
#[test]
fn rules_are_compared_by_what_they_close() {
    let rules = |list: &[(&str, FolderAccess)]| {
        let list = list
            .iter()
            .map(|(path, access)| ((*path).to_string(), *access));
        FolderRules::new(&list.collect(), &BTreeMap::new()).unwrap()
    };
    use FolderAccess::{Ask, Deny, Open};
    let none = rules(&[]);
    let family = rules(&[("/v/family", Ask)]);
    let opened = rules(&[("/v/family", Ask), ("/v/family/trip", Open)]);
    let all = rules(&[("/v", Deny)]);
    for (a, b, expected) in [
        (&none, &none, true),
        (&none, &family, false),
        (&family, &none, true),
        (&family, &opened, true),
        (&opened, &family, false),
        (&all, &opened, true),
        (&opened, &all, false),
    ] {
        assert_eq!(a.close_all_of(b), expected, "{a:?} against {b:?}");
    }
}
