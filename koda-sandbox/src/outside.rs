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
//! events. A command that needs those is the user's to run in a terminal. On
//! Linux a command in the sandbox is kept from them as well, then: it can
//! connect to any socket it can see.
//!
//! What this doesn't close: a server or a computer it reaches over the network,
//! this one by `ssh` included, and what it leaves for later, such as a line in a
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

/// `ssh-agent`'s socket, for git over SSH with keys the agent holds. Not
/// `gpg-agent`'s, which can stand in for it: its settings name a program that it
/// runs.
pub(crate) fn ssh_agent() -> Option<PathBuf> {
    let socket = PathBuf::from(std::env::var_os("SSH_AUTH_SOCK")?);
    let socket = socket.is_absolute().then_some(socket)?;
    let socket = socket.canonicalize().unwrap_or(socket);
    (!socket.to_string_lossy().contains("gpg-agent")).then_some(socket)
}

/// Where programs listen that would run something, or open a file, for a
/// command, as the user or as root: the user's own folder for such sockets, whole,
/// and the system's by name.
#[cfg(target_os = "linux")]
pub(crate) fn acting_sockets(project_root: &Path) -> Vec<PathBuf> {
    // SAFETY: always succeeds.
    let user = PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() }));
    let set = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    // `unix:path=/run/user/1000/bus,guid=…`
    let bus = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();
    let bus = bus
        .split([',', ';'])
        .find_map(|part| part.strip_prefix("unix:path="));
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
    let found = of_system
        .iter()
        .map(|name| Path::new("/run").join(name))
        .chain(
            [
                "/var/lib/incus/unix.socket",
                "/var/snap/lxd/common/lxd/unix.socket",
            ]
            .map(PathBuf::from),
        )
        .chain([user])
        .chain(set)
        .chain(bus.map(PathBuf::from));
    let mut found: Vec<PathBuf> = found
        // By its real path: bubblewrap mounts nothing over a link.
        .filter_map(|path| path.canonicalize().ok())
        .flat_map(|path| beside(&path, &[project_root, &std::env::temp_dir()]))
        .collect();
    // Those in a folder that is closed whole are gone with it.
    found.sort();
    let mut outermost: Vec<PathBuf> = Vec::new();
    for path in found {
        if !outermost.iter().any(|above| path.starts_with(above)) {
            outermost.push(path);
        }
    }
    outermost
}

/// `path`, or, where the command needs one of `kept` in it, what else is there.
#[cfg(target_os = "linux")]
fn beside(path: &Path, kept: &[&Path]) -> Vec<PathBuf> {
    if !kept.iter().any(|kept| kept.starts_with(path)) {
        return vec![path.to_path_buf()];
    }
    // Every file is below the root and the temp folder: those hold no sockets by
    // their name.
    if !path.starts_with("/run") || kept.contains(&path) {
        return Vec::new();
    }
    let inside = std::fs::read_dir(path).into_iter().flatten().flatten();
    inside
        .flat_map(|entry| beside(&entry.path(), kept))
        .collect()
}

/// The other paths that `path`, or a part of it, has on this machine as it is now: where a file
/// system, or a part of it, is mounted a second time.
///
/// # Errors
///
/// They can't be read.
#[cfg(target_os = "linux")]
pub fn names_now(path: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mounts = std::fs::read_to_string("/proc/self/mountinfo")?;
    Ok(other_names(path, &mounts))
}

/// Nothing is mounted twice where this isn't Linux.
///
/// # Errors
///
/// None.
#[cfg(not(target_os = "linux"))]
pub fn names_now(_path: &Path) -> std::io::Result<Vec<PathBuf>> {
    Ok(Vec::new())
}

/// The other paths that `path`, or a part of it, has on this machine: where a file system, or a
/// part of it, is mounted a second time. `mounts` is `/proc/self/mountinfo`.
#[cfg(target_os = "linux")]
pub(crate) fn other_names(path: &Path, mounts: &str) -> Vec<PathBuf> {
    struct Mount<'a> {
        device: &'a str,
        root: PathBuf,
        at: PathBuf,
    }
    // `36 35 98:0 /mnt1 /mnt2 rw,noatime …`, spaces and the like as `\040`.
    let named = |field: &str| {
        let mut parts = field.split('\\');
        let mut out = parts.next().unwrap_or_default().to_string();
        for part in parts {
            let code = part
                .get(..3)
                .and_then(|code| u8::from_str_radix(code, 8).ok());
            match code {
                Some(code) => {
                    out.push(char::from(code));
                    out.push_str(part.get(3..).unwrap_or_default());
                }
                None => out.push_str(part),
            }
        }
        PathBuf::from(out)
    };
    let mounts: Vec<Mount<'_>> = mounts
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ').skip(2);
            Some(Mount {
                device: fields.next()?,
                root: named(fields.next()?),
                at: named(fields.next()?),
            })
        })
        .collect();
    // The last of those above it is the one that shows.
    let within = |mount: &&Mount<'_>| path.starts_with(&mount.at);
    let deepest = mounts
        .iter()
        .filter(within)
        .map(|m| m.at.components().count())
        .max();
    let own = mounts
        .iter()
        .rfind(|m| within(m) && Some(m.at.components().count()) == deepest);
    let Some((own, below)) = own.and_then(|own| Some((own, path.strip_prefix(&own.at).ok()?)))
    else {
        return Vec::new();
    };
    let on_disk = own.root.join(below);
    let mut names: Vec<PathBuf> = mounts
        .iter()
        .filter(|mount| mount.device == own.device)
        .filter_map(|mount| match on_disk.strip_prefix(&mount.root) {
            Ok(below) => Some(mount.at.join(below)),
            // A part of it, mounted somewhere else.
            Err(_) => mount.root.starts_with(&on_disk).then(|| mount.at.clone()),
        })
        // `join` with nothing leaves a slash at the end.
        .map(|name| name.components().collect::<PathBuf>())
        .filter(|name| !name.starts_with(path) && name.exists())
        .collect();
    names.sort();
    names.dedup();
    names
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// A folder on a disk that is mounted twice, once from further down.
    #[test]
    fn a_second_mount_gives_a_second_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for folder in [
            "a/x y/private",
            "b/x y/private",
            "c/private",
            "d/private",
            "e",
        ] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let at = root.display();
        let mounts = format!(
            "1 0 8:1 / {at}/a rw - ext4 /dev/sda1 rw\n\
             2 0 8:1 / {at}/b ro - ext4 /dev/sda1 rw\n\
             3 0 8:1 /x\\040y {at}/c rw - ext4 /dev/sda1 rw\n\
             4 0 8:2 / {at}/d rw - ext4 /dev/sdb1 rw\n\
             5 0 8:1 /x\\040y/private/sub {at}/e rw - ext4 /dev/sda1 rw\n"
        );
        let names = other_names(&root.join("a/x y/private"), &mounts);
        let expected = ["b/x y/private", "c/private", "e"].map(|name| root.join(name));
        assert_eq!(names, expected);
        assert_eq!(
            other_names(&root.join("d/private"), &mounts),
            Vec::<PathBuf>::new()
        );
    }
}
