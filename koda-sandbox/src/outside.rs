//! Commands the user let out of the sandbox, in a thread with closed folders
//! ([`crate::FsPolicy::deny_read`]).
//!
//! Outside the sandbox nothing would hold a closed folder, so such a command
//! runs in one that closes little else: it writes everywhere, reaches every
//! host, and still can't read or change what is closed. Codex does the same
//! (`SandboxOverride::EscalatedSandboxWithRestrictions`), and as there a
//! machine without a sandbox runs no such command.
//!
//! Koda's settings, keys and server stay closed too: a command that could
//! change the settings would open the folder for the next one.
//!
//! What it can't have is another program acting for it, since that runs under
//! no rules of ours: no Docker, no `launchctl` or `systemd-run`, no Apple
//! events. A command that needs those is the user's to run in a terminal.
//!
//! What this doesn't close: a computer it reaches over the network, this one
//! by `ssh` included, and what it leaves for later, such as a line in a
//! shell's startup file, which then runs as the user.

use std::path::{Path, PathBuf};

use crate::SandboxPolicy;
use anyhow::Result;
use tokio::process::Command;

/// `command`, let out of the sandbox but for what `policy` closes. Refused
/// where there is no sandbox to hold it.
pub fn build_command(
    command: &str,
    project_root: &Path,
    policy: &SandboxPolicy,
) -> Result<Command> {
    anyhow::ensure!(
        crate::is_available(),
        "This thread has closed folders, and there is no sandbox here to keep a command out of \
         them, so it didn't run."
    );
    #[cfg(target_os = "macos")]
    return crate::seatbelt::build_outside(command, project_root, policy);
    #[cfg(target_os = "linux")]
    return crate::bwrap::build_outside(command, project_root, policy);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (command, project_root, policy);
        anyhow::bail!("There is no sandbox on this system.")
    }
}

/// The sockets of programs that hold the user's keys, which a command leaves
/// the sandbox to use: `ssh-agent`'s, and `gpg-agent`'s for signing.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn key_sockets(home: &str) -> Vec<PathBuf> {
    let agent = std::env::var_os("SSH_AUTH_SOCK").map(PathBuf::from);
    let gpg = ["S.gpg-agent", "S.keyboxd"].map(|name| Path::new(home).join(".gnupg").join(name));
    agent
        .into_iter()
        .chain(gpg)
        .filter(|socket| socket.is_absolute())
        .map(|socket| socket.canonicalize().unwrap_or(socket))
        .collect()
}

/// The sockets of programs that would run something, or open a file, for a
/// command, as the user or as root.
#[cfg(target_os = "linux")]
pub(crate) fn acting_sockets() -> Vec<PathBuf> {
    // SAFETY: always succeeds.
    let user = format!("/run/user/{}", unsafe { libc::getuid() });
    let of_user = ["bus", "systemd", "docker.sock", "podman", "containerd"];
    let of_system = [
        "docker.sock",
        "podman",
        "containerd",
        "crio",
        "dbus",
        "systemd/private",
        "libvirt",
        "snapd.socket",
        "lxd.socket",
    ];
    of_user
        .iter()
        .map(|name| Path::new(&user).join(name))
        .chain(of_system.iter().map(|name| Path::new("/run").join(name)))
        .chain(
            [
                "/var/lib/incus/unix.socket",
                "/var/snap/lxd/common/lxd/unix.socket",
            ]
            .map(PathBuf::from),
        )
        .collect()
}
