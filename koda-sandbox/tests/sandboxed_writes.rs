//! The worker inside the kernel sandbox ([`SandboxedFileSystem::spawn_in_sandbox`]),
//! which Koda's `Write` and `Edit` write through: the kernel checks each
//! path when the write touches it, so a folder swapped for a link out of the
//! writable roots after Koda checked the path can't redirect the write.
//!
//! Folders outside the sandbox's writable roots live in Cargo's target
//! folder (`CARGO_TARGET_TMPDIR`): the temp folders are writable roots.

#![cfg(unix)]

use koda_sandbox::fs::{FileSystem, FsError, SandboxedFileSystem, is_refused};
use koda_sandbox::worker_client::WorkerClient;
use koda_sandbox::{PathPattern, SandboxPolicy};
use std::path::Path;

/// A sandbox here, and the worker binary Cargo built for these tests.
fn ready() -> bool {
    koda_sandbox::worker_client::set_worker_binary_for_tests(
        env!("CARGO_BIN_EXE_koda-fs-worker").into(),
    );
    let report = koda_sandbox::current_runtime().check_dependencies();
    if !report.available {
        koda_sandbox::skip_test(format_args!("no sandbox backend ({})", report.backend));
    }
    report.available
}

/// The policy a project at `root` gets: write the project, nothing else
/// besides the temp folders.
fn project_policy(root: &Path) -> SandboxPolicy {
    let mut policy = SandboxPolicy::strict_default();
    policy.fs.allow_write = vec![PathPattern::from(root.canonicalize().unwrap())];
    policy
}

/// A folder the sandbox can't write.
fn outside() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

/// In the project the worker writes as Koda's process did: missing folders
/// made, the content whole.
#[tokio::test]
async fn the_worker_writes_in_the_project() {
    if !ready() {
        return;
    }
    let project = tempfile::tempdir().unwrap();
    let fs = SandboxedFileSystem::spawn_in_sandbox(project.path(), &project_policy(project.path()))
        .await
        .unwrap();
    let path = project.path().join("src/new/lib.rs");
    assert_eq!(fs.write(&path, b"fn main() {}\n").await.unwrap(), 13);
    assert_eq!(std::fs::read(&path).unwrap(), b"fn main() {}\n");
    // One worker, many writes.
    fs.write(&path, b"two\n").await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "two\n");
}

/// The rest of what the worker can do: a file is edited and read back, found
/// by name and by content, and one that isn't there is an error.
#[tokio::test]
async fn the_worker_does_the_other_file_operations() {
    if !ready() {
        return;
    }
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let fs = SandboxedFileSystem::spawn_in_sandbox(root, &project_policy(root))
        .await
        .unwrap();
    let path = root.join("notes.txt");
    std::fs::write(&path, "hello world\n").unwrap();

    assert_eq!(fs.edit(&path, "world", "rust", false).await.unwrap(), 1);
    assert_eq!(fs.read(&path, None).await.unwrap(), b"hello rust\n");
    assert_eq!(fs.stat(&path).await.unwrap().size, 11);
    assert_eq!(fs.glob("*.txt", root).await.unwrap().len(), 1);
    assert_eq!(fs.grep("rust", root, None).await.unwrap()[0].line, 1);
    let missing = fs.read(&root.join("missing"), None).await.unwrap_err();
    assert!(matches!(missing, FsError::Io(_)), "{missing}");
}

/// The worker has no part in the session Koda runs in, as a command has none,
/// and letting go of the client ends all of it: under bwrap, bwrap's fork and
/// the worker too, also when they can't see that their input has ended.
#[tokio::test]
async fn the_worker_leads_a_session_and_ends_with_its_client() {
    use koda_sandbox::process_group::{group_alive, group_of};
    if !ready() {
        return;
    }
    let project = tempfile::tempdir().unwrap();
    let policy = project_policy(project.path());
    let client = WorkerClient::spawn_sandboxed(project.path(), &policy)
        .await
        .unwrap();
    let pid = client.id().unwrap();
    let raw = libc::pid_t::try_from(pid).unwrap();
    // SAFETY: `getsid` takes a plain integer.
    assert_eq!(unsafe { libc::getsid(raw) }, raw);
    assert_eq!(group_of(pid), Some(pid));

    // Stopped, it can't end by itself.
    // SAFETY: `killpg` takes plain integers.
    assert_eq!(unsafe { libc::killpg(raw, libc::SIGSTOP) }, 0);
    drop(client);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while group_alive(pid) {
        assert!(std::time::Instant::now() < deadline, "it runs on");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// A project folder that became a link out of the sandbox, as a background
/// command can make one after Koda checked the path: the kernel refuses the
/// write, and nothing lands at the link's target, not even the temp file.
#[tokio::test]
async fn a_folder_swapped_for_a_link_out_is_refused() {
    if !ready() {
        return;
    }
    let project = tempfile::tempdir().unwrap();
    let outside = outside();
    let fs = SandboxedFileSystem::spawn_in_sandbox(project.path(), &project_policy(project.path()))
        .await
        .unwrap();
    // The folder was real when the worker started.
    let folder = project.path().join("docs");
    std::fs::create_dir(&folder).unwrap();
    fs.write(&folder.join("a.md"), b"before").await.unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink(outside.path(), &folder).unwrap();

    let err = fs
        .write(&folder.join("evil.plist"), b"<plist/>")
        .await
        .expect_err("a write through the link must be refused");
    assert!(
        is_refused(&err),
        "refused by the sandbox, not another error: {err}"
    );
    let left: Vec<_> = std::fs::read_dir(outside.path()).unwrap().collect();
    assert!(left.is_empty(), "nothing may land outside: {left:?}");
}

/// A policy widened with a folder, as for a write the person approved there,
/// lets the worker write it; the project's own policy doesn't.
#[tokio::test]
async fn a_widened_policy_writes_its_folder() {
    if !ready() {
        return;
    }
    let project = tempfile::tempdir().unwrap();
    let outside = outside();
    let target = outside.path().join("note.md");

    let narrow = project_policy(project.path());
    let fs = SandboxedFileSystem::spawn_in_sandbox(project.path(), &narrow)
        .await
        .unwrap();
    let err = fs.write(&target, b"x").await.unwrap_err();
    assert!(is_refused(&err), "{err}");

    let mut wide = narrow.clone();
    wide.fs
        .allow_write
        .push(outside.path().canonicalize().unwrap().into());
    let fs = SandboxedFileSystem::spawn_in_sandbox(project.path(), &wide)
        .await
        .unwrap();
    fs.write(&target, b"approved").await.unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "approved");
}

/// A file bigger than the old 1 MiB frame still makes it through.
#[tokio::test]
async fn a_large_file_fits() {
    if !ready() {
        return;
    }
    let project = tempfile::tempdir().unwrap();
    let fs = SandboxedFileSystem::spawn_in_sandbox(project.path(), &project_policy(project.path()))
        .await
        .unwrap();
    let content = vec![b'x'; 8 << 20];
    let path = project.path().join("big.txt");
    fs.write(&path, &content).await.unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 8 << 20);
}

/// The worker serves a session's writes for as long as it is open, so it
/// keeps no pipe of another command's: that one's reader sees its end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_worker_keeps_no_other_commands_pipe_open() {
    use std::os::fd::AsRawFd as _;
    if !ready() {
        return;
    }
    let project = tempfile::tempdir().unwrap();
    // Not marked close-on-exec, as a new pipe is for a moment on macOS.
    let (mut reader, writer) = std::io::pipe().unwrap();
    // SAFETY: fcntl on a descriptor owned here.
    let unmarked = unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFD, 0) };
    assert_eq!(unmarked, 0, "{}", std::io::Error::last_os_error());

    let fs = SandboxedFileSystem::spawn_in_sandbox(project.path(), &project_policy(project.path()))
        .await
        .unwrap();
    drop(writer);
    let read = tokio::task::spawn_blocking(move || {
        std::io::Read::read_to_end(&mut reader, &mut Vec::new())
    });
    let ended = tokio::time::timeout(std::time::Duration::from_secs(30), read).await;
    let file = project.path().join("after.txt");
    fs.write(&file, b"still here").await.unwrap();
    drop(fs);
    assert!(ended.is_ok(), "the worker kept the pipe");
}
