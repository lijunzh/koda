//! Stage 2: what runs inside bwrap before every sandboxed command, and then
//! becomes it.
//!
//! ```text
//! koda (host)
//!   └─> bwrap  --ro-bind / / … --unshare-user --unshare-pid --unshare-ipc …
//!         └─> koda-sandbox-stage2 sh -c "$command"     inside the sandbox
//!               ├─ behind the session's proxy only:
//!               │    ├─ listen on 127.0.0.1:0
//!               │    ├─ fork the bridge: that port ↔ the proxy's Unix socket
//!               │    └─ point HTTPS_PROXY etc. at the port
//!               ├─ refuse some system calls from here on (`seccomp`)
//!               └─ execvp sh -c "$command"
//! ```
//!
//! ## The bridge
//!
//! A command behind the proxy has a network namespace of its own
//! (`--unshare-net`), whose loopback isn't the host's, so the address of
//! Koda's proxy leads nowhere in it. A Unix socket crosses namespaces:
//! `BuiltInProxy::spawn` listens on one on the host
//! ([`crate::bwrap_proxy::spawn_uds_bridge`]), bwrap binds it in, and the
//! bridge carries each connection to it. bwrap has brought the loopback up.
//!
//! The bridge needs Unix sockets, which the command may not make, so it is
//! forked before the filter goes on. It is a process, not a thread, since
//! `execvp` ends every other thread. Its parent becomes the command, and
//! `PR_SET_PDEATHSIG` ends it when that exits.
//!
//! ## Why no tokio
//!
//! Stage 2 runs in every sandboxed shell invocation (every Bash tool
//! call). Pulling in a tokio runtime would add ~5 ms of startup latency
//! and ~3 MB to the binary. The bridge is just two `std::thread::spawn`
//! blocking copies.
//!
//! ## Failure modes
//!
//! Every failure here is fatal to the sandboxed command: without the bridge it
//! would time out on a dead `HTTPS_PROXY`, and without the filter it would run
//! with less than the sandbox promises. We exit with a distinctive code (88)
//! so callers can distinguish "sandbox setup failed" from "user command
//! failed".

#![cfg(target_os = "linux")]

use crate::bwrap_proxy::{STAGE2_REWRITE_KEYS_ENV_KEY, STAGE2_UDS_ENV_KEY, rewrite_proxy_url_port};
use anyhow::{Context, Result, bail};
use std::ffi::{CString, OsString};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

/// Exit code used when stage 2 fails before reaching execvp.
///
/// 88 is arbitrary but distinct from the standard 0/1/2/126/127 plus
/// the 64–78 sysexits range. Lets callers distinguish "sandbox setup
/// failed" from "user command failed/not found".
pub const STAGE2_SETUP_FAILED_EXIT: i32 = 88;

/// The first argument that makes Koda's own binary run stage 2 (see
/// [`crate::dispatch_helpers`]), as Codex's binary runs its sandbox helpers
/// by argument. Long and prefixed, so it can't be a real command line.
pub const STAGE2_ARG1: &str = "--koda-sandbox-stage2";

/// Run stage 2 for `argv` (a program name, then the user command) and
/// exit: a setup failure exits with [`STAGE2_SETUP_FAILED_EXIT`], and
/// success replaces the process with the user command.
pub fn main(argv: Vec<OsString>) -> ! {
    if let Err(e) = run(argv) {
        // Stage 2 setup failed before reaching execvp. Emit the error
        // to stderr so it shows up in the user's tool output — then
        // exit with a distinctive code so callers can tell setup
        // failure apart from user-command failure.
        eprintln!("koda-sandbox-stage2: {e:#}");
        std::process::exit(STAGE2_SETUP_FAILED_EXIT);
    }
    // `run` only returns on Err — success ends in `execvp`, which
    // replaces this process.
    unreachable!("stage2::run returned Ok without exec")
}

/// Stage 2 entry point. Called from `bin/koda-sandbox-stage2.rs`.
///
/// `argv` is the full argument vector the helper was invoked with;
/// `argv[0]` is the helper binary path (we don't use it), `argv[1..]`
/// is the user command we'll execvp into.
///
/// Never returns on success — it execs the user command. Returns
/// `Err` only if setup fails before exec.
pub fn run(argv: Vec<OsString>) -> Result<()> {
    if argv.len() < 2 {
        bail!("stage2: missing user command (usage: koda-sandbox-stage2 <cmd> [args...])");
    }
    if let Some(uds_path) = std::env::var_os(STAGE2_UDS_ENV_KEY) {
        start_bridge(PathBuf::from(uds_path))?;
    }
    crate::seccomp::install().context("stage2: limit system calls")?;

    // execvp into the user command. argv[1] is the program; argv[1..]
    // becomes the new argv.
    let prog = argv[1].clone();
    let prog_c = osstring_to_cstring(&prog).context("stage2: convert program name")?;
    let arg_cs: Vec<CString> = argv[1..]
        .iter()
        .map(osstring_to_cstring)
        .collect::<Result<Vec<_>>>()
        .context("stage2: convert command args")?;
    let arg_ptrs: Vec<*const libc::c_char> = arg_cs
        .iter()
        .map(|c| c.as_ptr())
        .chain(std::iter::once(std::ptr::null()))
        .collect();

    // SAFETY: pointers in `arg_ptrs` are kept alive by `arg_cs` for
    // the entire syscall duration; null terminator present.
    unsafe { libc::execvp(prog_c.as_ptr(), arg_ptrs.as_ptr()) };

    // Only reached if execvp failed.
    let err = std::io::Error::last_os_error();
    bail!("stage2: execvp({:?}) failed: {err}", prog);
}

/// Fork the bridge to the proxy's socket at `uds_path`, and point the proxy
/// variables at it.
fn start_bridge(uds_path: PathBuf) -> Result<()> {
    if !uds_path.exists() {
        bail!(
            "stage2: UDS bridge socket {} not found inside sandbox (was it bind-mounted with --bind?)",
            uds_path.display()
        );
    }

    // The ports of Koda's background servers this command may reach, and,
    // for a background command, the socket its own namespace is served on
    // (`bwrap_loopback`). Bound before the proxy listener, so its ephemeral
    // port can't take one of theirs.
    let loopback = crate::bwrap_loopback::Bridge::bind_from_env()
        .context("stage2: set up the loopback bridge")?;

    // Port 0 -> kernel-assigned ephemeral port. We must read the port back
    // before forking so the parent can rewrite env vars correctly.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .context("stage2: bind in-netns TCP listener")?;
    let local_port = listener
        .local_addr()
        .context("stage2: read in-netns listener port")?
        .port();

    // Fork a bridge child that owns the listener. It loops accept-and-pipe
    // until killed (by parent-death signal, since the user command becomes
    // its parent after execvp — same PID).
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        bail!("stage2: fork failed: {}", std::io::Error::last_os_error());
    }
    if pid == 0 {
        // Child: become the bridge.
        let own_ports = loopback.own_ports().chain([local_port]).collect();
        run_bridge_child(listener, uds_path, loopback, own_ports);
        // Unreachable in normal flow; if it returns we exit cleanly.
        unsafe { libc::_exit(0) };
    }

    // The host-side values point at 127.0.0.1:HOST_PORT which is unreachable
    // in this netns; we want them to point at our new in-netns listener.
    let rewrite_keys = std::env::var(STAGE2_REWRITE_KEYS_ENV_KEY).unwrap_or_default();
    for key in rewrite_keys.split(',').filter(|k| !k.is_empty()) {
        let Ok(old) = std::env::var(key) else {
            continue;
        };
        let Some(new) = rewrite_proxy_url_port(&old, local_port) else {
            // Pass-through if the value isn't a parseable URL —
            // user-supplied weirdness, not our problem here.
            continue;
        };
        // SAFETY: stage 2 is single-threaded at this point (the
        // bridge child is in a separate process via fork, not a
        // thread). std::env::set_var is sound when no other thread
        // is reading env.
        unsafe { std::env::set_var(key, new) };
    }

    // Clean up the stage 2 marker env vars so user commands don't
    // see (and potentially leak) our internal contract.
    unsafe {
        std::env::remove_var(STAGE2_UDS_ENV_KEY);
        std::env::remove_var(STAGE2_REWRITE_KEYS_ENV_KEY);
    }
    Ok(())
}

/// Convert an `OsString` to a `CString` for syscall use.
fn osstring_to_cstring(s: &OsString) -> Result<CString> {
    CString::new(s.clone().into_vec())
        .with_context(|| format!("stage2: argv contains NUL byte: {s:?}"))
}

/// Body of the bridge child process. Runs forever (until killed by
/// parent-death signal) accepting TCP connections and forwarding each
/// to a Unix socket connection.
///
/// One blocking thread per accepted connection — fine because the
/// concurrent connection count is bounded by what the user's command
/// produces, and these threads spend their lives in `read`/`write`
/// syscalls (cheap).
fn run_bridge_child(
    listener: TcpListener,
    uds_path: PathBuf,
    loopback: crate::bwrap_loopback::Bridge,
    own_ports: Vec<u16>,
) {
    // PR_SET_PDEATHSIG: when our parent (which becomes the user
    // command after execvp — same PID) exits, send us SIGTERM. Without
    // this, a forked bridge would orphan into init and survive
    // forever.
    unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0) };

    // Race window: the parent may have already exited between fork
    // and prctl. Check explicitly.
    if unsafe { libc::getppid() } == 1 {
        return;
    }

    loopback.spawn(own_ports);
    loop {
        let (tcp, _) = match listener.accept() {
            Ok(p) => p,
            Err(_) => return, // listener closed
        };
        let path = uds_path.clone();
        std::thread::spawn(move || {
            let uds = match UnixStream::connect(&path) {
                Ok(s) => s,
                Err(_) => return,
            };
            let _ = bridge_two_streams(tcp, uds);
        });
    }
}

/// Bidirectional copy between a TCP and a Unix stream. Returns when
/// either direction EOFs.
pub(crate) fn bridge_two_streams(tcp: TcpStream, uds: UnixStream) -> std::io::Result<()> {
    let tcp_r = tcp.try_clone()?;
    let mut tcp_w = tcp;
    let uds_r = uds.try_clone()?;
    let mut uds_w = uds;

    let h = std::thread::spawn(move || copy_until_eof(tcp_r, &mut uds_w));
    let _ = copy_until_eof(uds_r, &mut tcp_w);
    let _ = h.join();
    Ok(())
}

/// `std::io::copy` with a fixed buffer; tolerates `Interrupted` (EINTR).
fn copy_until_eof<R: Read, W: Write>(mut r: R, w: &mut W) -> std::io::Result<u64> {
    let mut buf = [0u8; 8 * 1024];
    let mut total = 0u64;
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) => return Ok(total),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        w.write_all(&buf[..n])?;
        total += n as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osstring_to_cstring_rejects_nul() {
        let s = OsString::from_vec(b"foo\0bar".to_vec());
        assert!(osstring_to_cstring(&s).is_err());
    }

    #[test]
    fn osstring_to_cstring_accepts_normal_strings() {
        let s = OsString::from("sh");
        let c = osstring_to_cstring(&s).unwrap();
        assert_eq!(c.to_bytes(), b"sh");
    }

    #[test]
    fn copy_until_eof_handles_simple_payload() {
        // Self-contained pipe roundtrip — no syscalls beyond memory.
        let mut input = std::io::Cursor::new(b"hello world".to_vec());
        let mut output: Vec<u8> = Vec::new();
        let n = copy_until_eof(&mut input, &mut output).unwrap();
        assert_eq!(n, 11);
        assert_eq!(&output, b"hello world");
    }

    #[test]
    fn stage2_setup_failed_exit_is_88() {
        // Locked-in API: callers (notably the e2e test in 3c.1.e)
        // assert on this exit code to distinguish setup failure from
        // user-command failure. Bumping it is a breaking change.
        assert_eq!(STAGE2_SETUP_FAILED_EXIT, 88);
    }
}
