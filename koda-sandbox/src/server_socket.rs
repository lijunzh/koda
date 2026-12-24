//! Koda's shared server (`koda serve`), closed to sandboxed commands.
//!
//! The server acts for the user: whoever can send it requests can answer an
//! approval or add an MCP server, which Koda starts outside the sandbox. The
//! socket's own checks can't tell a sandboxed command from a client, since
//! both run as the user, so both backends hide the socket, as Codex's hide
//! its daemon's: the folder can't be read, written or connected into, and no
//! folder above it can be renamed to bring it out from under the rule.
//!
//! - **Its usual folder** (`koda/serve` in Koda's config folder) is always
//!   closed, whether or not a server runs, so one that starts during a
//!   command is closed to it too.
//! - **A socket somewhere else** (`koda serve --listen unix://…`) is closed
//!   to the commands of the process listening there ([`protect_socket`]).
//!
//! The user's `screen` and `tmux` sessions are closed with it: they run what
//! they are sent as the user, too.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// The folder of the server's socket, in a config folder (`~/.config`).
pub const SERVER_SUBDIR: &str = "koda/serve";

static SOCKETS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Close `socket`, which this process listens at, to every sandboxed command
/// it starts from now on.
pub fn protect_socket(socket: &Path) {
    let socket = std::path::absolute(socket).unwrap_or_else(|_| socket.to_path_buf());
    let mut sockets = SOCKETS.lock().unwrap_or_else(PoisonError::into_inner);
    if !sockets.contains(&socket) {
        sockets.push(socket);
    }
}

/// The sockets [`protect_socket`] was given, as the kernel names them.
pub(crate) fn sockets() -> Vec<PathBuf> {
    SOCKETS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|socket| real(socket))
        .collect()
}

/// The server's usual folders for `home`, as the kernel names them.
pub(crate) fn folders(home: &str) -> Vec<PathBuf> {
    crate::defaults::config_folders(home)
        .into_iter()
        .map(|config| real(&config.join(SERVER_SUBDIR)))
        .collect()
}

/// Where `tmux` keeps the user's sessions unless told otherwise.
#[cfg(unix)]
pub(crate) fn tmux_folder() -> PathBuf {
    in_tmux_folder(Path::new("/tmp"))
}

#[cfg(unix)]
fn in_tmux_folder(folder: &Path) -> PathBuf {
    // SAFETY: always succeeds.
    folder.join(format!("tmux-{}", unsafe { libc::getuid() }))
}

/// The account's name, as `screen` looks it up. `$USER` may be unset, as in a
/// container, or someone else's, as after `su`.
#[cfg(unix)]
fn login() -> Option<&'static str> {
    static LOGIN: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let look_up = || {
        let mut buffer = vec![0; 16 * 1024];
        // SAFETY: `passwd` is plain data, which `getpwuid_r` fills in.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found = std::ptr::null_mut();
        // SAFETY: every pointer is valid for the call, and the length is
        // `buffer`'s.
        unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                &mut entry,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            );
        }
        if found.is_null() {
            return None;
        }
        // SAFETY: `found` isn't null, so `pw_name` is a string in `buffer`.
        let name = unsafe { std::ffi::CStr::from_ptr(entry.pw_name) };
        Some(name.to_str().ok()?.to_string())
    };
    LOGIN.get_or_init(look_up).as_deref()
}

/// Where `screen` and `tmux` keep the user's sessions: folders, by their
/// builds' defaults and the user's settings, and the socket of the `tmux`
/// session Koda was started in, which may be anywhere. A link is left out: a
/// command can make one in a temp folder, and would have this close what it
/// points to.
#[cfg(unix)]
pub(crate) fn sessions(home: &str) -> Vec<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    // `/tmp/tmux-501/default,1234,0`
    let inside = std::env::var("TMUX").unwrap_or_default();
    let inside = inside.split(',').next().map(PathBuf::from);
    // `screen`'s folder in one that all users share. In `/tmp` only that one
    // is closed: `/tmp/screens` may as well hold someone's screenshots.
    let own = login().map(|name| format!("S-{name}"));
    let own = own.iter().flat_map(|own| {
        ["/tmp/screen", "/tmp/screens", "/tmp/uscreens"].map(|shared| Path::new(shared).join(own))
    });
    let mut paths: Vec<PathBuf> = ["/run/screen", "/run/screens"]
        .map(PathBuf::from)
        .into_iter()
        .chain(own)
        .chain([Path::new(home).join(".screen"), tmux_folder()])
        .chain(var("TMPDIR").map(|folder| folder.join(".screen")))
        .chain(var("SCREENDIR"))
        .chain(var("TMUX_TMPDIR").map(|folder| in_tmux_folder(&folder)))
        .chain(inside)
        .filter(|path| path.is_absolute() && !path.is_symlink())
        .map(|path| real(&path))
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

/// `path` with every symlink in the part that exists resolved, so a rule
/// made before the folder exists still names it once it does.
fn real(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|ancestor| {
            let real = ancestor.canonicalize().ok()?;
            let rest = path.strip_prefix(ancestor).ok()?;
            Some(if rest.as_os_str().is_empty() {
                real
            } else {
                real.join(rest)
            })
        })
        .unwrap_or_else(|| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_resolved_as_far_as_it_exists() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("there")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("there"), root.join("link")).unwrap();
            assert_eq!(real(&root.join("link/not/yet")), root.join("there/not/yet"));
        }
        assert_eq!(real(&root.join("there")), root.join("there"));
    }

    #[cfg(unix)]
    #[test]
    fn the_login_is_the_accounts() {
        let id = std::process::Command::new("id")
            .arg("-un")
            .output()
            .unwrap();
        let id = String::from_utf8(id.stdout).unwrap();
        assert_eq!(login(), Some(id.trim()));
    }
}
