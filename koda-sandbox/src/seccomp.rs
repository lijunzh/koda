//! The system calls a sandboxed command may not make on Linux.
//!
//! Namespaces and mounts hold files, processes and IP addresses, but not Unix
//! sockets: a command can connect to any it can see, and the program behind it
//! runs as the user, outside the sandbox. So a command makes IPv4 and IPv6
//! sockets only, as on macOS, whose profile refuses the others. One that needs
//! Docker, say, asks to run outside.
//!
//! The rules are Codex's for a command that reaches the network through its
//! proxy (`linux-sandbox/src/seccomp.rs`, `ProxyRouted`). Codex has another set
//! for a command with no network, which refuses `connect` and the like too.
//! Koda has one: such a command has a network namespace of its own, with
//! nothing in it to connect to.

#![cfg(target_os = "linux")]

use anyhow::{Context, Result};
use seccompiler::{
    BackendError, BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition,
    SeccompFilter, SeccompRule,
};
use std::collections::BTreeMap;

/// Calls refused whatever their arguments.
const REFUSED: [libc::c_long; 7] = [
    // Another process's memory and calls. A command's PID namespace has only
    // its own, but before Linux 4.8 a tracer could change a call after this
    // filter had passed it.
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    // These make sockets without `socket`.
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    // The kernel may start a program for it, outside every namespace.
    libc::SYS_request_key,
];

/// Refuse those calls from here on (`EPERM`), to this thread and every program
/// it starts. Nothing they do lifts it.
pub(crate) fn install() -> Result<()> {
    let filter = SeccompFilter::new(
        rules()?,
        SeccompAction::Allow,
        SeccompAction::Errno(libc::EPERM as u32),
        std::env::consts::ARCH.try_into()?,
    )?;
    let program: BpfProgram = filter.try_into()?;
    seccompiler::apply_filter(&program).context("install the system-call filter")
}

type Rules = BTreeMap<i64, Vec<SeccompRule>>;

fn rules() -> Result<Rules> {
    let mut rules = Rules::new();
    for call in REFUSED {
        refuse(&mut rules, call, &[]);
    }
    let internet = unless_family(&[libc::AF_INET, libc::AF_INET6])?;
    refuse(&mut rules, libc::SYS_socket, &[internet]);
    // Both ends of a pair are the command's own.
    let unix = unless_family(&[libc::AF_UNIX])?;
    refuse(&mut rules, libc::SYS_socketpair, &[unix]);
    Ok(rules)
}

/// Matches a call whose first argument, a socket's family, is none of
/// `families`.
fn unless_family(families: &[libc::c_int]) -> Result<SeccompRule, BackendError> {
    let isnt = |family: &libc::c_int| {
        SeccompCondition::new(0, SeccompCmpArgLen::Dword, SeccompCmpOp::Ne, *family as u64)
    };
    SeccompRule::new(families.iter().map(isnt).collect::<Result<_, _>>()?)
}

/// Refuse `call` where one of `when` matches, or always without any.
fn refuse(rules: &mut Rules, call: libc::c_long, when: &[SeccompRule]) {
    // An x86-64 kernel may take x32 calls too, under the same architecture:
    // the same numbers with a bit set, and for some a number of their own,
    // which Linux before 5.4 also took without the bit.
    #[cfg(target_arch = "x86_64")]
    {
        const X32: libc::c_long = 0x4000_0000;
        rules.insert(call | X32, when.to_vec());
        let own = match call {
            libc::SYS_ptrace => Some(521),
            libc::SYS_process_vm_readv => Some(539),
            libc::SYS_process_vm_writev => Some(540),
            _ => None,
        };
        if let Some(number) = own {
            rules.insert(number, when.to_vec());
            rules.insert(number | X32, when.to_vec());
        }
    }
    rules.insert(call, when.to_vec());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};
    use std::os::unix::net::{UnixDatagram, UnixListener, UnixStream};

    /// A socket of `family`, or why there is none.
    fn socket(family: libc::c_int, kind: libc::c_int) -> std::io::Result<()> {
        // SAFETY: plain integers, and the descriptor is closed.
        match unsafe { libc::socket(family, kind | libc::SOCK_CLOEXEC, 0) } {
            -1 => Err(Error::last_os_error()),
            fd => {
                unsafe { libc::close(fd) };
                Ok(())
            }
        }
    }

    /// What `call` answers with null arguments, which do nothing where it is
    /// allowed.
    fn errno_of(call: libc::c_long) -> Option<i32> {
        // SAFETY: no call listed in `REFUSED` does anything with these.
        let answer = unsafe { libc::syscall(call, 0, 0, 0, 0, 0, 0) };
        (answer == -1).then(|| Error::last_os_error().raw_os_error().unwrap())
    }

    #[test]
    fn a_filtered_thread_makes_internet_sockets_and_pairs_only() {
        // The filter holds the thread that installs it, not the test runner.
        std::thread::spawn(|| {
            let dir = tempfile::tempdir().unwrap();
            let theirs = dir.path().join("theirs.sock");
            let _listener = UnixListener::bind(&theirs).unwrap();
            assert!(UnixStream::connect(&theirs).is_ok(), "before the filter");

            install().unwrap();

            let refused = |result: std::io::Result<()>, what: &str| {
                let kind = result.expect_err(what).kind();
                assert_eq!(kind, ErrorKind::PermissionDenied, "{what}");
            };
            refused(UnixStream::connect(&theirs).map(drop), "connecting");
            let own = dir.path().join("own.sock");
            refused(UnixListener::bind(own).map(drop), "listening");
            refused(UnixDatagram::unbound().map(drop), "a datagram socket");
            for family in [libc::AF_NETLINK, libc::AF_VSOCK, libc::AF_PACKET] {
                refused(socket(family, libc::SOCK_DGRAM), "another family");
            }
            for call in REFUSED {
                assert_eq!(errno_of(call), Some(libc::EPERM), "call {call}");
            }

            assert!(UnixStream::pair().is_ok());
            assert!(UnixDatagram::pair().is_ok());
            assert!(socket(libc::AF_INET, libc::SOCK_STREAM).is_ok());
            // A machine without IPv6 says so with another error.
            if let Err(e) = socket(libc::AF_INET6, libc::SOCK_DGRAM) {
                assert_ne!(e.kind(), ErrorKind::PermissionDenied);
            }
        })
        .join()
        .unwrap();
    }
}
