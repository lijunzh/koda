//! A command starts with stdin, stdout and stderr, and none of Koda's other
//! open files.
//!
//! Rust marks what it opens close-on-exec, so a child normally gets nothing
//! else. macOS can't do that in one step for a pipe (Linux's `pipe2` can):
//! the pipe is made, then marked. A command started by another thread
//! between the two keeps the pipe. If it is one that stays, such as an MCP
//! server, whoever reads that pipe to its end waits as long as it runs: a
//! session's `git` had long exited, and opening the session hung on it.
//!
//! So a command that may run for long starts through [`stdio_only`], as
//! Codex starts its MCP servers, the model's commands and its file helper
//! (`DescriptorPolicy::Explicit`).

use tokio::process::Command;

/// Start `cmd` with its stdin, stdout and stderr only.
///
/// The rest is marked close-on-exec rather than closed: one of them is how
/// the child tells Koda that the program couldn't be started.
#[cfg(unix)]
pub fn stdio_only(cmd: &mut Command) {
    // SAFETY: `mark_the_rest` only makes system calls that are safe after a
    // fork, and allocates nothing.
    unsafe {
        cmd.pre_exec(|| {
            mark_the_rest();
            Ok(())
        });
    }
}

/// Windows shim, as in [`crate::process_group`].
#[cfg(not(unix))]
pub fn stdio_only(_cmd: &mut Command) {}

/// Mark every descriptor above stderr close-on-exec. The command starts even
/// if that fails, as in Codex.
#[cfg(target_os = "macos")]
fn mark_the_rest() {
    // Asked without a buffer, the kernel gives the size a list of all open
    // descriptors would take: no open one has a higher number than that.
    // SAFETY: no buffer is passed, and its size says so.
    let bytes = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDLISTFDS,
            0,
            std::ptr::null_mut(),
            0,
        )
    };
    let size = std::mem::size_of::<libc::proc_fdinfo>() as libc::c_int;
    for fd in libc::STDERR_FILENO + 1..bytes / size {
        // SAFETY: fcntl on a number that isn't open only returns an error.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
}

/// Mark every descriptor above stderr close-on-exec. The command starts even
/// if that fails (a kernel before 5.11), as in Codex.
#[cfg(target_os = "linux")]
fn mark_the_rest() {
    // SAFETY: close_range takes no pointers, and changes this process only.
    unsafe {
        libc::syscall(
            libc::SYS_close_range,
            libc::STDERR_FILENO + 1,
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        )
    };
}

/// The sandbox runs on macOS and Linux only.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn mark_the_rest() {}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
    use std::process::Stdio;
    use std::time::Duration;

    /// A pipe whose write end a child inherits, as one macOS has made and
    /// not marked yet. Its number is far above the others, so all of them
    /// have to be looked at.
    fn unmarked_pipe() -> (std::io::PipeReader, OwnedFd) {
        let (reader, writer) = std::io::pipe().unwrap();
        // SAFETY: `F_DUPFD` gives a new descriptor, owned here.
        let writer = unsafe {
            let fd = libc::fcntl(writer.as_raw_fd(), libc::F_DUPFD, 200);
            assert!(fd >= 200, "{}", std::io::Error::last_os_error());
            OwnedFd::from_raw_fd(fd)
        };
        (reader, writer)
    }

    /// However a long command starts, it keeps no pipe of another command:
    /// that one's reader sees its end while the long one still runs.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_running_command_keeps_no_other_pipe_open() {
        for how in ["stdio_only", "isolate", "attach"] {
            let (mut reader, writer) = unmarked_pipe();
            // `cat` runs until its stdin ends: the pipe, or the terminal.
            let mut cmd = Command::new("cat");
            cmd.stdin(Stdio::piped()).stdout(Stdio::null());
            let terminal = crate::pty::open().unwrap();
            match how {
                "stdio_only" => stdio_only(&mut cmd),
                "isolate" => crate::process_group::isolate(&mut cmd),
                _ => crate::pty::attach(&mut cmd, &terminal.terminal).unwrap(),
            }
            let mut child = cmd.spawn().unwrap();
            drop(writer);
            let read = tokio::task::spawn_blocking(move || {
                std::io::Read::read_to_end(&mut reader, &mut Vec::new())
            });
            let ended = tokio::time::timeout(Duration::from_secs(30), read).await;
            let running = child.try_wait().unwrap().is_none();
            child.kill().await.unwrap();
            assert!(ended.is_ok(), "{how}: the command kept the pipe");
            assert!(running, "{how}: the command had stopped");
        }
    }

    /// A program that isn't there is still an error of the spawn: the
    /// descriptor that says so is marked, not closed.
    #[tokio::test]
    async fn a_missing_program_is_still_reported() {
        let mut cmd = Command::new("/no/such/program");
        stdio_only(&mut cmd);
        let error = cmd.spawn().unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound, "{error}");
    }
}
