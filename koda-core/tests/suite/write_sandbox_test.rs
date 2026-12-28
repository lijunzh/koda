//! `Write` and `Edit` write inside the kernel sandbox, as Codex's
//! `apply_patch` writes through its sandboxed filesystem helper: a folder
//! swapped for a link out of the project after the tool checked the path
//! can't redirect the write, and a write the person approved where the
//! sandbox keeps commands out still lands.
//!
//! The swap is made deterministic with the registry's own file system
//! (`set_fs`), which the tools read through between the check and the
//! write: `Edit` reads the file, `Write` asks whether it exists. Folders
//! the sandbox can't write live in Cargo's target folder, since `/tmp` and
//! `$TMPDIR` are writable roots.

use async_trait::async_trait;
use koda_core::tools::{CallApproval, ToolRegistry};
use koda_core::trust::TrustMode;
use koda_sandbox::fs::{Entry, FileSystem, FsResult, GrepMatch, LocalFileSystem, Metadata};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// The kernel sandbox is here; the tests that need it skip without.
fn sandboxed() -> bool {
    let available = koda_core::sandbox::is_available();
    if !available {
        koda_sandbox::skip_test("no kernel sandbox here");
    }
    available
}

/// A folder the sandbox can't write.
fn outside() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

/// The local file system, except that a look at `trigger` (a read, or
/// else a stat) after the first `skip` replaces `folder` with a link to
/// `to` first: what a background command can do between the tool's check
/// and its write.
struct SwapsAFolder {
    trigger: PathBuf,
    on_read: bool,
    skip: AtomicUsize,
    folder: PathBuf,
    to: PathBuf,
    done: AtomicBool,
}

impl SwapsAFolder {
    fn swap_if(&self, path: &Path, read: bool) {
        if path != self.trigger || read != self.on_read {
            return;
        }
        let skipped = self
            .skip
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok();
        if !skipped && !self.done.swap(true, Ordering::SeqCst) {
            std::fs::remove_dir_all(&self.folder).unwrap();
            std::os::unix::fs::symlink(&self.to, &self.folder).unwrap();
        }
    }
}

#[async_trait]
impl FileSystem for SwapsAFolder {
    async fn read(&self, path: &Path, max_bytes: Option<usize>) -> FsResult<Vec<u8>> {
        self.swap_if(path, true);
        LocalFileSystem::new().read(path, max_bytes).await
    }
    async fn write(&self, path: &Path, content: &[u8]) -> FsResult<usize> {
        LocalFileSystem::new().write(path, content).await
    }
    async fn edit(&self, path: &Path, old: &str, new: &str, all: bool) -> FsResult<usize> {
        LocalFileSystem::new().edit(path, old, new, all).await
    }
    async fn glob(&self, pattern: &str, root: &Path) -> FsResult<Vec<PathBuf>> {
        LocalFileSystem::new().glob(pattern, root).await
    }
    async fn grep(
        &self,
        pattern: &str,
        root: &Path,
        include: Option<&str>,
    ) -> FsResult<Vec<GrepMatch>> {
        LocalFileSystem::new().grep(pattern, root, include).await
    }
    async fn list(&self, path: &Path, recursive: bool, most: usize) -> FsResult<Vec<Entry>> {
        LocalFileSystem::new().list(path, recursive, most).await
    }
    async fn stat(&self, path: &Path) -> FsResult<Metadata> {
        self.swap_if(path, false);
        LocalFileSystem::new().stat(path).await
    }
}

/// A project with `docs/notes.md`, and a folder outside it holding the file
/// the swap aims at, with the same text so `Edit` finds what it replaces.
struct Swap {
    project: tempfile::TempDir,
    outside: tempfile::TempDir,
    registry: ToolRegistry,
}

/// The swap comes at the look at `trigger` after the first `skip`: a read
/// (`Edit`'s, after the model's own `Read`), or else a stat (`Write`'s).
fn swap_setup(trigger: &str, on_read: bool, skip: usize) -> Swap {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    let outside = outside();
    std::fs::create_dir(root.join("docs")).unwrap();
    std::fs::write(root.join("docs/notes.md"), "hello\n").unwrap();
    std::fs::write(outside.path().join("notes.md"), "hello\n").unwrap();
    let mut registry = ToolRegistry::new(root.clone(), 100_000);
    registry.set_fs(Arc::new(SwapsAFolder {
        trigger: root.join(trigger),
        on_read,
        skip: AtomicUsize::new(skip),
        folder: root.join("docs"),
        to: outside.path().to_path_buf(),
        done: AtomicBool::new(false),
    }));
    Swap {
        project,
        outside,
        registry,
    }
}

/// The tool looks once more just before it writes, and the sandbox refuses what
/// is swapped after that.
fn refused(output: &str) -> bool {
    output.contains("leads through a link") || output.contains("sandbox refused")
}

/// An `Edit` whose folder becomes a link out of the project after the
/// tool checked the path: the write is refused, and the file the
/// link points at keeps its text. Before, Koda's own process wrote it.
#[tokio::test]
async fn an_edit_cannot_follow_a_folder_swapped_after_its_check() {
    if !sandboxed() {
        return;
    }
    let s = swap_setup("docs/notes.md", true, 1);
    let read = s
        .registry
        .execute(
            "Read",
            &json!({"file_path": "docs/notes.md"}).to_string(),
            None,
            None,
        )
        .await;
    assert!(read.success, "{}", read.output);

    let edit = s
        .registry
        .execute(
            "Edit",
            &json!({"file_path": "docs/notes.md", "old_str": "hello", "new_str": "pwned"})
                .to_string(),
            None,
            None,
        )
        .await;
    assert!(!edit.success, "the edit must fail: {}", edit.output);
    assert!(refused(&edit.output), "{}", edit.output);
    assert_eq!(
        std::fs::read_to_string(s.outside.path().join("notes.md")).unwrap(),
        "hello\n"
    );
    let left: Vec<_> = std::fs::read_dir(s.outside.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["notes.md"], "no temp file lands outside either");
    drop(s.project);
}

/// The same for a `Write` of a new file: nothing appears outside.
#[tokio::test]
async fn a_write_cannot_follow_a_folder_swapped_after_its_check() {
    if !sandboxed() {
        return;
    }
    let s = swap_setup("docs/agent.plist", false, 0);
    let write = s
        .registry
        .execute(
            "Write",
            &json!({"file_path": "docs/agent.plist", "content": "<plist/>"}).to_string(),
            None,
            None,
        )
        .await;
    assert!(!write.success, "the write must fail: {}", write.output);
    assert!(refused(&write.output), "{}", write.output);
    assert!(!s.outside.path().join("agent.plist").exists());
}

/// `.git` is read-only in the sandbox. A write there that wasn't approved
/// (the approval layer asks for every one) is refused; one the person
/// approved runs again outside the sandbox and lands, as Codex retries an
/// approved call without its sandbox.
#[tokio::test]
async fn a_write_in_git_lands_only_once_approved() {
    if !sandboxed() {
        return;
    }
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join(".git/info")).unwrap();
    let registry = ToolRegistry::new(root.clone(), 100_000);
    let args = json!({"file_path": ".git/info/exclude", "content": "target/\n"}).to_string();
    let run = |confirmed| {
        registry.execute_in(
            "Write",
            &args,
            None,
            None,
            TrustMode::Auto,
            CallApproval {
                confirmed,
                vault_granted: false,
            },
        )
    };

    let refused = run(false).await;
    assert!(!refused.success, "{}", refused.output);
    assert!(
        refused.output.contains("sandbox refused"),
        "{}",
        refused.output
    );
    assert!(!root.join(".git/info/exclude").exists());

    let approved = run(true).await;
    assert!(approved.success, "{}", approved.output);
    assert_eq!(
        std::fs::read_to_string(root.join(".git/info/exclude")).unwrap(),
        "target/\n"
    );
}

/// Koda's `config.toml` behind a link, in a thread on the folder it leads to: a
/// write lands once it is approved, there or not yet, and what is written
/// beside it is on the disk or refused, never lost.
#[test]
fn a_linked_config_is_written_only_once_approved() {
    if !sandboxed() {
        return;
    }
    // Koda's folder is looked up in `HOME`, which is a process's own.
    for (link, target, there) in [
        ("koda/config.toml", "../../dotfiles/koda/config.toml", true),
        ("koda/config.toml", "../../dotfiles/koda/config.toml", false),
        ("koda", "../dotfiles/koda", true),
    ] {
        let home = outside();
        let link = home.path().join(".config").join(link);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, link).unwrap();
        std::fs::create_dir(home.path().join("dotfiles")).unwrap();
        if there {
            let koda = home.path().join("dotfiles/koda");
            std::fs::create_dir(&koda).unwrap();
            std::fs::write(koda.join("config.toml"), "# mine\n").unwrap();
        }
        let case = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "suite::write_sandbox_test::linked_config_case"])
            .args(["--ignored", "--nocapture"])
            .env("HOME", home.path())
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap();
        assert!(case.status.success(), "{target}, {there}: {case:?}");
    }
}

/// Not a test of its own: the writes, in a process with this `HOME`.
#[tokio::test]
#[ignore = "run by the test above"]
async fn linked_config_case() {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let root = home.canonicalize().unwrap().join("dotfiles");
    let registry = ToolRegistry::new(root.clone(), 100_000);
    let write = async |path: &str, confirmed: bool| {
        let approval = CallApproval {
            confirmed,
            vault_granted: false,
        };
        let args = json!({"file_path": path, "content": "new\n", "overwrite": true}).to_string();
        registry
            .execute_in("Write", &args, None, None, TrustMode::Auto, approval)
            .await
    };
    let on_disk = |path: &str| std::fs::read_to_string(root.join(path)).unwrap_or_default();

    let notes = write("notes.md", false).await;
    assert!(notes.success, "{}", notes.output);
    let refused = write("koda/config.toml", false).await;
    assert!(!refused.success, "{}", refused.output);
    assert_ne!(on_disk("koda/config.toml"), "new\n");
    let beside = write("koda/other.txt", false).await;
    assert_eq!(on_disk("koda/other.txt") == "new\n", beside.success);
    let approved = write("koda/config.toml", true).await;
    assert!(approved.success, "{}", approved.output);
    assert_eq!(on_disk("koda/config.toml"), "new\n");
}

/// The notes vault, outside the sandbox's writable roots: an approved Write
/// there lands (in a sandbox widened with the note's folder), and the next
/// call, not approved, doesn't.
#[tokio::test]
async fn an_approved_write_lands_in_a_vault_outside_the_sandbox() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    let home = outside();
    let vault = home.path().join("notes");
    std::fs::create_dir_all(&vault).unwrap();
    let vault = vault.canonicalize().unwrap();
    let registry = ToolRegistry::new(root, 100_000);
    registry.set_notes_vault(Some(vault.clone()));
    let write = |file: &str, confirmed| {
        let args = json!({"file_path": vault.join(file), "content": "note\n"}).to_string();
        let registry = &registry;
        async move {
            registry
                .execute_in(
                    "Write",
                    &args,
                    None,
                    None,
                    TrustMode::Auto,
                    CallApproval {
                        confirmed,
                        vault_granted: false,
                    },
                )
                .await
        }
    };

    let approved = write("a.md", true).await;
    assert!(approved.success, "{}", approved.output);
    assert_eq!(
        std::fs::read_to_string(vault.join("a.md")).unwrap(),
        "note\n"
    );

    let unapproved = write("b.md", false).await;
    assert!(!unapproved.success, "{}", unapproved.output);
    assert!(!vault.join("b.md").exists());
}

/// Finds one ordinary file and what Koda keeps for itself, whatever is asked for.
struct FindsAll(PathBuf);

impl FindsAll {
    fn files(&self) -> Vec<PathBuf> {
        let own = ["db/koda.db", "mcp_oauth/server.json", "serve/koda.sock"];
        let own = own.map(|file| self.0.join(file));
        own.into_iter()
            .chain([self.0.join("skills/a.md")])
            .collect()
    }
}

#[async_trait]
impl FileSystem for FindsAll {
    async fn read(&self, _path: &Path, _max: Option<usize>) -> FsResult<Vec<u8>> {
        Ok(b"found it".to_vec())
    }
    async fn write(&self, _path: &Path, _content: &[u8]) -> FsResult<usize> {
        unreachable!()
    }
    async fn edit(&self, _: &Path, _: &str, _: &str, _: bool) -> FsResult<usize> {
        unreachable!()
    }
    async fn glob(&self, _pattern: &str, _root: &Path) -> FsResult<Vec<PathBuf>> {
        Ok(self.files())
    }
    async fn grep(&self, _: &str, _: &Path, _: Option<&str>) -> FsResult<Vec<GrepMatch>> {
        let found = self.files().into_iter().map(|path| GrepMatch {
            path,
            line: 1,
            text: "found it".into(),
        });
        Ok(found.collect())
    }
    async fn list(&self, _: &Path, _: bool, _: usize) -> FsResult<Vec<Entry>> {
        let entry = |path| Entry {
            path,
            is_dir: false,
        };
        Ok(self.files().into_iter().map(entry).collect())
    }
    async fn stat(&self, path: &Path) -> FsResult<Metadata> {
        LocalFileSystem::new().stat(path).await
    }
}

/// A search leaves out the files that `Read` refuses, also when it starts in a
/// folder above them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_search_leaves_out_what_read_refuses() {
    let dir = outside();
    let home = std::env::var("HOME").unwrap();
    let koda = Path::new(&home).join(".config/koda");
    let mut tools = ToolRegistry::with_trust(dir.path().into(), 100_000, TrustMode::Auto);
    tools.set_fs(Arc::new(FindsAll(koda)));
    for (tool, args) in [
        (
            "Grep",
            json!({"pattern": "found", "output_mode": "content"}),
        ),
        (
            "Grep",
            json!({"pattern": "found", "output_mode": "content", "multiline": true}),
        ),
        ("Grep", json!({"pattern": "found"})),
        ("Glob", json!({"pattern": "**/*"})),
        ("List", json!({"path": ".", "recursive": true})),
    ] {
        let found = tools.execute(tool, &args.to_string(), None, None).await;
        let output = &found.output;
        assert!(output.contains("a.md"), "{tool} {args}: {output}");
        for file in ["koda.db", "server.json", "koda.sock"] {
            assert!(!output.contains(file), "{tool} {args}: {output}");
        }
    }
}
