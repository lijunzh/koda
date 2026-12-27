//! A command starts with stdin, stdout and stderr, and none of Koda's other
//! open files.
//!
//! Rust marks what it opens close-on-exec, so a child normally gets nothing
//! else that Koda opened. For a pipe on macOS its standard library takes two
//! steps (on Linux one, `pipe2`): the pipe is made, then marked. A command
//! started by another thread between the two keeps the pipe. If it is one
//! that stays, such as an MCP server, whoever reads that pipe to its end
//! waits as long as it runs: a thread's `git` had long exited, and opening
//! the thread hung on it.
//!
//! So a command that may run for long starts through [`stdio_only`], as
//! Codex's MCP servers and commands get only the files they are given
//! (`DescriptorPolicy::Explicit`).
//!
//! The price: started this way, the child reports on a pipe whether its
//! program could be started, and the start waits for that, unable to time
//! out. That pipe is made in two steps too, so a command started without
//! [`stdio_only`] can keep it, and the start then takes until that command
//! ends.
//!
//! So what starts without it soon ends, such as Koda's own `git`, but for
//! two: `koda serve`, which a client starts in the background, and the model
//! server `koda-oss` starts. The process that starts those runs its commands
//! one after another then.

use tokio::process::Command;

/// Start `cmd` with its stdin, stdout and stderr only. A program that can't
/// be started is still an error of the spawn: the pipe that says so is
/// marked close-on-exec already, and stays open until then.
#[cfg(unix)]
pub fn stdio_only(cmd: &mut Command) {
    // SAFETY: `leave_the_rest` only makes system calls that are safe after a
    // fork, and allocates nothing.
    unsafe {
        cmd.pre_exec(|| {
            leave_the_rest();
            Ok(())
        });
    }
}

/// Windows shim, as in [`crate::process_group`].
#[cfg(not(unix))]
pub fn stdio_only(_cmd: &mut Command) {}

/// The path of an open file, as the kernel names it: where it is now, whatever
/// name or link it was opened by.
///
/// # Errors
///
/// The system can't say, as for a file that was deleted.
#[cfg(target_os = "macos")]
pub fn path_of(file: &std::fs::File) -> std::io::Result<std::path::PathBuf> {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::ffi::OsStringExt as _;
    let mut buffer = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: the descriptor is open for the call, and the buffer has the size
    // `F_GETPATH` fills at most.
    let got = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buffer.as_mut_ptr()) };
    if got == -1 {
        return Err(std::io::Error::last_os_error());
    }
    let end = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
    buffer.truncate(end);
    Ok(std::ffi::OsString::from_vec(buffer).into())
}

/// The path of an open file, as the kernel names it: where it is now, whatever
/// name or link it was opened by.
///
/// # Errors
///
/// The system can't say.
#[cfg(target_os = "linux")]
pub fn path_of(file: &std::fs::File) -> std::io::Result<std::path::PathBuf> {
    use std::os::fd::AsRawFd as _;
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

/// No system to ask.
///
/// # Errors
///
/// Always.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn path_of(_file: &std::fs::File) -> std::io::Result<std::path::PathBuf> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Close every descriptor above stderr that isn't marked close-on-exec, as
/// Codex's `close_inherited_fds_except` does on macOS. The command starts
/// even if that fails.
#[cfg(target_os = "macos")]
fn leave_the_rest() {
    // Asked without a buffer, the kernel gives the size of the whole
    // descriptor table and a little more, not of the open ones' list: no
    // descriptor's number is past it.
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
        // SAFETY: fcntl on a number that isn't open only returns an error,
        // and what is closed is this child's own copy.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 && flags & libc::FD_CLOEXEC == 0 {
                libc::close(fd);
            }
        }
    }
}

/// Mark every descriptor above stderr close-on-exec, as Codex does on Linux.
/// The command starts even if that fails (a kernel before 5.11). Codex then
/// goes through `/proc`; Koda doesn't, since Rust's pipes are marked as they
/// are made here.
#[cfg(target_os = "linux")]
fn leave_the_rest() {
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
fn leave_the_rest() {}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
    use std::process::Stdio;
    use std::time::Duration;

    /// A pipe whose write end a child inherits, as one Rust has made on macOS
    /// and not marked yet. Its number is far above the others, so all of them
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

    /// A program that isn't there is still an error of the spawn: the pipe
    /// that says so isn't closed with the rest.
    #[tokio::test]
    async fn a_missing_program_is_still_reported() {
        let mut cmd = Command::new("/no/such/program");
        stdio_only(&mut cmd);
        let error = cmd.spawn().unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound, "{error}");
    }
}
