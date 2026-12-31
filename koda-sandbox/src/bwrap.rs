//! Linux bwrap (bubblewrap) backend.
//!
//! Generates a `bwrap` command-line invocation that mounts the host
//! filesystem read-only, then re-binds the project root + caches as
//! read-write, and shadows koda's own secrets with `--tmpfs`.
//!
//! ## Layering
//!
//! Same conceptual three-layer overlay as the seatbelt backend:
//!
//!   1. Base view (`base_cmd`)             — `--ro-bind /` then writable carve-outs,
//!      in user and PID namespaces of its own
//!   2. What the policy opens, then what stays read-only in it: credentials,
//!      Koda's own folders and the policy's denies (`apply_filesystem`)
//!   3. Hardcoded full-deny tmpfs overlays — koda secrets and sockets
//!
//! Empty policy → behavior byte-identical to pre-#934 (Phase 0 invariant).
//!
//! ## Kernel-enforced egress (Phase 3c.1)
//!
//! When the caller supplies a proxy port AND a UDS bridge socket
//! (built by [`crate::bwrap_proxy::spawn_uds_bridge`]) is reachable,
//! [`build_command`] hands off to [`build_command_with_proxy`] which
//! adds:
//!
//!   - `--unshare-net` — a fresh net namespace. It has no routes to
//!     anywhere except its own (initially-down) loopback. **This is the
//!     kernel enforcement**: direct TCP from the sandbox to anywhere
//!     fails at `connect()` with ENETUNREACH.
//!   - `--bind <uds> <uds>` — make the host UDS bridge socket
//!     reachable inside the sandbox.
//!   - Replaces `-- sh -c <cmd>` with
//!     `-- /path/to/koda-sandbox-stage2 sh -c <cmd>` so the in-netns
//!     `lo`-bring-up + TCP↔UDS bridge runs before the user command.
//!
//! ## Mapping policy → bwrap flags
//!
//! | Policy field                  | bwrap rendering                       |
//! |-------------------------------|---------------------------------------|
//! | `fs.allow_write`              | `--bind <path> <path>` (writable)     |
//! | `fs.deny_write_within_allow`  | `--ro-bind <path> <path>` (post-bind) |
//! | `fs.deny_read`                | `--tmpfs <path>`, last of all         |
//! | `fs.allow_read_within_deny`   | the mounts before it again, inside    |
//!
//! A later mount hides an earlier one, also those in the folder it is of. So
//! we emit the broad rules first, then the narrower carve-outs.

#![cfg(target_os = "linux")]

use crate::defaults::{CREDENTIAL_CONFIG_FULL_DENY, PROTECTED_PROJECT_SUBDIRS};
use crate::policy::SandboxPolicy;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use tokio::process::Command;

/// Env-var override for the [`stage2_command`] discovery (mirrors
/// `KODA_FS_WORKER_BIN`). Used by the bwrap-runtime e2e tests.
pub const STAGE2_BIN_ENV_KEY: &str = "KODA_SANDBOX_STAGE2_BIN";

/// Comma-separated list of env vars stage 2 will rewrite in-netns.
/// Kept in lockstep with [`crate::proxy::env::proxy_env_vars`] — every
/// `*_PROXY` key that function emits must appear here so stage 2's
/// rewriter visits all of them.
const STAGE2_PROXY_REWRITE_KEYS: &str =
    "HTTPS_PROXY,HTTP_PROXY,ALL_PROXY,https_proxy,http_proxy,all_proxy";

/// The namespaces every command gets, whatever its network, as in Codex.
///
/// Without a PID namespace of its own a command can signal any process of
/// the user's, and without an IPC namespace read and remove their System V
/// shared memory. The user namespace, which bwrap makes unasked only when it
/// isn't root, keeps it from reading their environment where the host's
/// `/proc` has to stay ([`can_mount_proc`]).
const NAMESPACES: [&str; 3] = ["--unshare-user", "--unshare-pid", "--unshare-ipc"];

/// Build a `bwrap` Command for the given command + project root.
///
/// See module docs for layering. An empty `policy` produces the same
/// arg vector as pre-#934.
pub fn build_command(
    command: &str,
    project_root: &Path,
    policy: &SandboxPolicy,
) -> Result<Command> {
    if !is_available() {
        anyhow::bail!(
            "Sandbox requested but bwrap is not installed. \
             Install with: apt install bubblewrap  /  dnf install bubblewrap"
        );
    }

    let (mut cmd, home) = base_cmd(project_root);
    apply_filesystem(&mut cmd, &home, project_root, policy)?;
    // A network namespace of its own with no bridge out: loopback only.
    if policy.net.offline {
        cmd.args(["--unshare-net"]);
    }
    cmd.args(["--", "sh", "-c", command])
        .current_dir(project_root);
    // #1228: scrub the LLM-bound shell's env down to the allowlist.
    // bwrap inherits-and-forwards parent env to the inner sh by default,
    // so without this the inner shell sees OPENAI_API_KEY etc. The kernel
    // namespaces gate filesystem + network but NOT env.
    crate::env::scrub(&mut cmd, command);
    Ok(cmd)
}

/// Like [`build_command`] but also wires up the kernel-enforced egress
/// proxy via the stage 2 helper (Phase 3c.1.d).
///
/// `proxy_port` is the host-side TCP port the proxy is listening on
/// (used purely as a debug breadcrumb in the resulting Command —
/// stage 2 reads the in-netns ephemeral port from its own listener).
///
/// `uds_path` is the UDS bridge socket the host bridge
/// ([`crate::bwrap_proxy::spawn_uds_bridge`]) is listening on. Must
/// exist; we bind-mount it into the sandbox so stage 2 can
/// `connect()` to it.
///
/// `stage2` starts stage 2 (located via [`stage2_command`]): Koda's own
/// binary with its marker argument, or the standalone helper. The host
/// filesystem is bind-mounted read-only into the sandbox, so the same
/// path is reachable from inside.
///
/// `loopback` names the background servers the command may reach, and for
/// a background command the socket to serve its own namespace on
/// ([`crate::bwrap_loopback`]); its `ports` are seatbelt's and ignored here.
pub fn build_command_with_proxy(
    command: &str,
    project_root: &Path,
    policy: &SandboxPolicy,
    proxy_port: u16,
    uds_path: &Path,
    stage2: &Stage2Command,
    loopback: &crate::Loopback,
) -> Result<Command> {
    if !is_available() {
        anyhow::bail!(
            "Sandbox requested but bwrap is not installed. \
             Install with: apt install bubblewrap  /  dnf install bubblewrap"
        );
    }

    let (mut cmd, home) = base_cmd(project_root);
    apply_filesystem(&mut cmd, &home, project_root, policy)?;

    // #1228: scrub the LLM-bound shell's env down to the allowlist BEFORE
    // we add the STAGE2_* control vars below — env_clear() inside scrub()
    // would otherwise wipe stage2's env, breaking the proxy bridge.
    // Order matters: scrub first, then layer koda's own infrastructure
    // env on top.
    crate::env::scrub(&mut cmd, command);

    // Network isolation. The fresh netns has no routes anywhere
    // except its own (initially-down) loopback — that's the kernel
    // enforcement. It needs `base_cmd`'s `--unshare-user` when bwrap runs
    // unprivileged, and its `--unshare-pid` keeps the bridge child from
    // leaking PIDs into the host PID space (and gives stage 2's
    // PR_SET_PDEATHSIG a clean parent to track).
    cmd.arg("--unshare-net");

    // Bind-mount the UDS bridge socket so stage 2 can connect() to
    // it. The base `--bind /tmp /tmp` already covers our default UDS
    // location, but emit the explicit pair so the dependency is
    // visible in snapshots and survives future base layout changes.
    let uds_str = uds_path.to_string_lossy().into_owned();
    cmd.args(["--bind", &uds_str, &uds_str]);

    // Tell stage 2 (a) where the UDS lives and (b) which env keys to
    // rewrite. Setting on the parent Command propagates to the child
    // because bwrap doesn't `--clearenv` by default.
    cmd.env(crate::bwrap_proxy::STAGE2_UDS_ENV_KEY, &uds_str);
    cmd.env(
        crate::bwrap_proxy::STAGE2_REWRITE_KEYS_ENV_KEY,
        STAGE2_PROXY_REWRITE_KEYS,
    );
    // Debug breadcrumb — never read by stage 2 itself.
    cmd.env("KODA_SANDBOX_PROXY_PORT_DEBUG", proxy_port.to_string());

    // The loopback bridge to Koda's background servers. Their sockets
    // share one directory, bound in explicitly since it may not be under
    // `/tmp`.
    if !loopback.forwards.is_empty() || loopback.serve.is_some() {
        let dir = crate::bwrap_loopback::socket_dir();
        if dir.is_dir() {
            let dir = dir.to_string_lossy().into_owned();
            cmd.args(["--bind", &dir, &dir]);
        }
        if !loopback.forwards.is_empty() {
            cmd.env(
                crate::bwrap_loopback::FORWARDS_ENV_KEY,
                crate::bwrap_loopback::encode_forwards(&loopback.forwards),
            );
        }
        if let Some(socket) = &loopback.serve {
            cmd.env(crate::bwrap_loopback::SERVE_ENV_KEY, socket);
        }
    }

    // Replace the usual `-- sh -c <cmd>` terminator with the stage 2
    // helper. Stage 2 sets up the in-netns bridge then execvp's
    // ["sh", "-c", command].
    cmd.arg("--")
        .arg(&stage2.program)
        .args(&stage2.args)
        .args(["sh", "-c", command])
        .current_dir(project_root);
    Ok(cmd)
}

/// Everything the command's view of the disk has on top of [`base_cmd`]'s,
/// the same with and without the proxy.
///
/// The order decides what is closed: a bind shows the host's folder afresh,
/// without what an earlier one closed in it. So all that opens a folder comes
/// first, then what stays read-only, and what is hidden last. The project's own
/// bind came after the credentials' once, and a thread on the home folder had
/// Koda's keys to read and `~/.ssh` to write.
fn apply_filesystem(
    cmd: &mut Command,
    home: &str,
    project_root: &Path,
    policy: &SandboxPolicy,
) -> Result<()> {
    // Gap 1 of #1072: protect git hooks + config when allow_git_config=false.
    if !policy.fs.allow_git_config {
        let root = project_root.to_string_lossy();
        apply_git_config_deny(cmd, &root);
    }
    for bind in opening_args(policy) {
        cmd.args(&bind);
    }
    let mut writable = vec![project_root.to_path_buf(), "/tmp".into()];
    writable.extend(tmpdir(home));
    let allowed = policy.fs.allow_write.iter();
    writable.extend(allowed.map(|root| root.as_path().to_path_buf()));
    let (credentials, mut koda_folders) = closed_in_home(home, &writable);
    let linked = linked_config_binds(home, project_root, policy)?;
    koda_folders.extend(linked.read_only);
    koda_folders.sort();
    koda_folders.dedup();
    let mut held = std::collections::BTreeSet::from_iter(server_folder_pins(&writable, home));
    let closed = policy.fs.stay_in_place();
    held.extend(
        folders_above(
            credentials.iter().chain(&koda_folders).chain(&closed),
            &writable,
        )
        .into_iter()
        .filter(|folder| folder.is_dir()),
    );
    let koda_closed = !koda_folders.is_empty();
    // Bound over themselves, so that they can't be renamed, all together and
    // outermost first: a later bind of a folder above would undo one.
    for folder in held {
        cmd.arg("--bind").arg(&folder).arg(&folder);
    }
    for path in credentials.into_iter().chain(koda_folders) {
        cmd.arg("--ro-bind").arg(&path).arg(&path);
    }
    for (option, path) in linked.placeholders {
        match option {
            Placeholder::File => cmd.args(["--ro-bind", "/dev/null"]).arg(&path),
            // Read-only, or what a command puts there would be lost.
            Placeholder::Folder => cmd.arg("--tmpfs").arg(&path).arg("--remount-ro").arg(&path),
        };
    }
    // A thread in one of Koda's worktrees keeps its own checkout.
    if koda_closed && in_koda_worktree(home, project_root) {
        cmd.arg("--bind").arg(project_root).arg(project_root);
    }
    // What has gone since it was looked up is skipped: a test suite beside this
    // command may make and remove repositories all the time. One that goes while
    // bwrap mounts it still stops the command from starting.
    for git in crate::nested_git::read_only(policy, project_root) {
        cmd.arg("--ro-bind-try").arg(&git).arg(&git);
    }
    for bind in closing_args(policy) {
        cmd.args(&bind);
    }
    apply_koda_protection(cmd, project_root, policy);
    hold_histories(cmd, &policy.fs);
    hide_koda_secrets(cmd, home);
    apply_socket_masks(cmd, home);
    if !policy.fs.deny_read.is_empty() {
        mask_acting_sockets(cmd, project_root);
    }
    close_folders(cmd, &policy.fs)
}

/// Keep a command from the programs that would act for it
/// ([`crate::outside::acting_sockets`]).
fn mask_acting_sockets(cmd: &mut Command, project_root: &Path) {
    for path in crate::outside::acting_sockets(project_root) {
        if !path.is_dir() {
            cmd.args(["--ro-bind", "/dev/null"]).arg(&path);
            continue;
        }
        cmd.arg("--tmpfs").arg(&path);
        cmd.arg("--remount-ro").arg(&path);
    }
}

/// `command` as the user let it out of the sandbox, held to what `policy`
/// closes ([`crate::outside`]).
pub fn build_outside(
    command: &str,
    project_root: &Path,
    policy: &SandboxPolicy,
) -> Result<Command> {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
    let mut cmd = Command::new("bwrap");
    cmd.args(["--dev-bind", "/", "/"])
        .args(NAMESPACES)
        .args(["--cap-drop", "ALL"]);
    if can_mount_proc() {
        cmd.args(["--proc", "/proc"]);
    }
    let everywhere = [PathBuf::from("/")];
    let (_, koda_folders) = closed_in_home(&home, &everywhere);
    let closed = policy.fs.stay_in_place();
    let mut held = std::collections::BTreeSet::from_iter(server_folder_pins(&everywhere, &home));
    held.extend(folders_above(
        closed.iter().chain(&koda_folders),
        &everywhere,
    ));
    for folder in held.iter().filter(|folder| folder.is_dir()) {
        cmd.arg("--dev-bind").arg(folder).arg(folder);
    }
    for path in koda_folders {
        cmd.arg("--ro-bind").arg(&path).arg(&path);
    }
    // A thread in one of Koda's worktrees keeps its own checkout.
    if in_koda_worktree(&home, project_root) {
        cmd.arg("--dev-bind").arg(project_root).arg(project_root);
    }
    hold_histories(&mut cmd, &policy.fs);
    hide_koda_secrets(&mut cmd, &home);
    apply_socket_masks(&mut cmd, &home);
    close_folders(&mut cmd, &policy.fs)?;
    cmd.args(["--", "sh", "-c", command])
        .current_dir(project_root);
    crate::env::scrub(&mut cmd, command);
    Ok(cmd)
}

/// Close what `fs` closes ([`crate::FsPolicy::deny_read`]), after every other
/// mount: an empty, read-only folder over each closed one, `/dev/null` over a
/// file. What is open in one is mounted into it again as it was, with every
/// mount that was in it.
///
/// Nobody may look into the empty folder, as in Codex, or git's status would name
/// what is in it as deleted. One with an open folder in it has to let a command
/// through to that.
///
/// The folders above, as far as a command may write them, are mount points of
/// their own by now ([`apply_filesystem`]), so that a closed one can't be moved
/// away from its name. What isn't there can't be covered, and holds nothing.
/// Nor can what is reached through a link that a command could replace: no
/// command runs then. A folder that is mounted a second time is closed there,
/// too.
fn close_folders(cmd: &mut Command, fs: &crate::FsPolicy) -> Result<()> {
    if fs.borders().is_empty() && fs.held.is_empty() {
        return Ok(());
    }
    let mount_table = std::fs::read_to_string("/proc/self/mountinfo")
        .context("couldn't read which file systems are mounted, so no folder can be closed")?;
    let other_names = |path: &Path| crate::outside::other_names(path, &mount_table);
    // What is open in one is open there, too.
    let mut named = fs.clone();
    for list in [&mut named.deny_read, &mut named.allow_read_within_deny] {
        for path in list.clone() {
            let path = path.as_path();
            let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
            list.extend(other_names(&real).into_iter().map(Into::into));
        }
    }
    let borders = named.borders();
    let before = mounts_of(cmd)?;
    let shown_read_only = |path: &Path| {
        let above = before
            .iter()
            .rev()
            .find(|mount| path.starts_with(&mount.at));
        above.is_some_and(|mount| mount.read_only)
    };
    for held in fs.held.iter().map(crate::PathPattern::as_path) {
        // Read-only where it is. Nothing holds a link, though, nor one that
        // isn't there.
        if !held.is_symlink() {
            if held.exists() {
                for held in other_names(held).iter().map(PathBuf::as_path).chain([held]) {
                    cmd.arg("--ro-bind").arg(held).arg(held);
                }
            }
            continue;
        }
        let within = held.parent().unwrap_or(held);
        anyhow::ensure!(
            shown_read_only(within) || !may_write(within),
            "The link {} decides which folders are closed, and on Linux nothing keeps a command \
             from replacing it. Put what it leads to in its place, or, if it leads to a folder \
             in folder_access, name that by its real path.",
            held.display()
        );
    }
    let mounts = mounts_of(cmd)?;
    let mut covered = Vec::new();
    for (path, closed) in &borders {
        let Ok(real) = path.canonicalize() else {
            continue;
        };
        // In a folder that is hidden whole already ([`mask_acting_sockets`]).
        let hidden = |mount: &Mount| mount.args.iter().any(|arg| arg == "--tmpfs");
        let hides = |mount: &&Mount| hidden(mount) && real.starts_with(&mount.at);
        if before.iter().any(|mount| hides(&mount)) || covered.contains(&real) {
            continue;
        }
        if !closed {
            let at = |mount: &&Mount| real.starts_with(&mount.at);
            let read_only = mounts
                .iter()
                .rev()
                .find(at)
                .is_none_or(|mount| mount.read_only);
            let bind = if read_only { "--ro-bind" } else { "--bind" };
            cmd.arg(bind).arg(&real).arg(&real);
            let inside = mounts
                .iter()
                .filter(|mount| mount.at != real && mount.at.starts_with(&real));
            for mount in inside {
                cmd.args(&mount.args);
            }
        } else if real.is_dir() {
            let opens = |path: &Path| path.canonicalize().is_ok_and(|p| p.starts_with(&real));
            let passed = borders.iter().any(|(path, closed)| !closed && opens(path));
            let mode = if passed { "111" } else { "000" };
            cmd.args(["--perms", mode]).arg("--tmpfs").arg(&real);
            covered.push(real);
        } else {
            cmd.args(["--ro-bind", "/dev/null"]).arg(&real);
        }
    }
    // Once what is open in them has its place. Read-only, or what a command
    // puts there would be lost without a word.
    for folder in covered {
        cmd.arg("--remount-ro").arg(folder);
    }
    Ok(())
}

/// Keep a command from committing in a repository that has something closed in it.
/// Git can't see it here, takes it for deleted, and would commit that. On macOS it
/// may see that it is there ([`crate::seatbelt::closed_folder_rules`]).
///
/// Before anything is hidden: a bind shows a folder afresh, without what an earlier
/// mount hid in it.
fn hold_histories(cmd: &mut Command, fs: &crate::FsPolicy) {
    let closed = fs.borders().into_iter().filter(|(_, closed)| *closed);
    let real = closed.filter_map(|(path, _)| path.canonicalize().ok());
    let git: std::collections::BTreeSet<PathBuf> =
        real.flat_map(|path| histories_above(&path)).collect();
    for git in git {
        cmd.arg("--ro-bind-try").arg(&git).arg(&git);
    }
}

/// Where the repositories that `path` is in keep what the next commit has: their
/// `.git`, or the folder that it leads to, as a link or a file (a worktree's, or
/// one made with `--separate-git-dir`).
///
/// A command can put anything in the place of a `.git`. So only an ordinary file is
/// read, a pipe would be waited for, and what it leads to counts only if git would
/// take it for a repository, and never if `path` is in it: read-only, that would
/// keep a command from the whole project.
fn histories_above(path: &Path) -> Vec<PathBuf> {
    /// Longer than any path that git writes there.
    const LONGEST: u64 = 16 * 1024;
    let above = path.ancestors().skip(1).map(|top| top.join(".git"));
    let real = above.filter_map(|git| {
        let found = git.metadata().ok()?;
        let leads_to = if found.is_dir() {
            git
        } else if found.is_file() && found.len() <= LONGEST {
            let text = std::fs::read_to_string(&git).ok()?;
            git.parent()?.join(text.strip_prefix("gitdir:")?.trim())
        } else {
            return None;
        };
        let real = leads_to.canonicalize().ok()?;
        let is_git = real.join("HEAD").is_file()
            && (real.join("objects").is_dir() || real.join("commondir").is_file());
        (is_git && !path.starts_with(&real)).then_some(real)
    });
    real.collect()
}

/// Whether the user may change what is in `folder`.
fn may_write(folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes());
    // SAFETY: `access` reads a string that ends, for the time of the call.
    path.is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0)
}

/// One mount of a `bwrap` command.
struct Mount {
    /// Its options, as given.
    args: Vec<std::ffi::OsString>,
    /// Where it is.
    at: PathBuf,
    read_only: bool,
}

/// The mounts `cmd` has so far, in order. A `--perms` belongs to the mount
/// after it, a `--remount-ro` to the one before. An option it doesn't know is an
/// error: taken for one without a value, it would hide what comes after it.
fn mounts_of(cmd: &Command) -> Result<Vec<Mount>> {
    let mut mounts: Vec<Mount> = Vec::new();
    let mut args = cmd.as_std().get_args().map(std::ffi::OsStr::to_os_string);
    let mut before = Vec::new();
    while let Some(option) = args.next() {
        let name = option.to_string_lossy().into_owned();
        let takes = match name.as_str() {
            "--bind" | "--ro-bind" | "--ro-bind-try" | "--dev-bind" => 2,
            "--tmpfs" | "--proc" | "--dev" | "--remount-ro" | "--perms" | "--cap-drop" => 1,
            "--unshare-user" | "--unshare-pid" | "--unshare-ipc" | "--unshare-net" => 0,
            _ => anyhow::bail!("bwrap's {name} isn't known here, so no folder can be closed"),
        };
        let mut given = vec![option];
        given.extend(args.by_ref().take(takes));
        let at = given.last().map(PathBuf::from).unwrap_or_default();
        match name.as_str() {
            "--perms" => before = given,
            "--remount-ro" => {
                if let Some(mount) = mounts.iter_mut().rev().find(|mount| mount.at == at) {
                    mount.args.extend(given);
                    mount.read_only = true;
                }
            }
            "--cap-drop" => {}
            _ if takes > 0 => mounts.push(Mount {
                args: std::mem::take(&mut before)
                    .into_iter()
                    .chain(given)
                    .collect(),
                at,
                read_only: name.starts_with("--ro-bind"),
            }),
            _ => {}
        }
    }
    Ok(mounts)
}

/// The user's credentials, and Koda's own folders with what their
/// `config.toml` leads to, that `writable` folders hold: what stays read-only
/// there, as the seatbelt backend keeps it by name. Only what exists, since
/// nothing else can be bound: a command in a thread on the home folder can
/// still make a missing one, or put a folder in a link's place. And no device
/// that one is linked to, such as `/dev/null`, which every command writes.
fn closed_in_home(home: &str, writable: &[PathBuf]) -> (Vec<PathBuf>, Vec<PathBuf>) {
    use crate::defaults::{credentials_below, koda_folders_below};
    let mut credentials = std::collections::BTreeSet::new();
    let mut koda_folders = std::collections::BTreeSet::new();
    for root in writable.iter().filter_map(|root| root.canonicalize().ok()) {
        credentials.extend(credentials_below(home, &root).into_iter().map(|c| c.real));
        for (koda, config) in koda_folders_below(home, &root) {
            koda_folders.extend([koda.real, config.real]);
        }
    }
    let there = |paths: std::collections::BTreeSet<PathBuf>| {
        use std::os::unix::fs::FileTypeExt as _;
        let kept = |path: &PathBuf| {
            let found = path.metadata().map(|found| found.file_type());
            found.is_ok_and(|kind| !kind.is_char_device() && !kind.is_block_device())
        };
        paths.into_iter().filter(kept).collect()
    };
    (there(credentials), there(koda_folders))
}

/// What keeps a command from changing where a linked `config.toml` of Koda's
/// leads ([`crate::protected_folders::linked_configs`]).
#[derive(Debug, Default)]
struct LinkedConfigBinds {
    /// Files and folders that stay read-only.
    read_only: Vec<PathBuf>,
    /// What isn't there: a command that made it would write Koda's settings.
    placeholders: Vec<(Placeholder, PathBuf)>,
}

#[derive(Debug, Clone, Copy)]
enum Placeholder {
    File,
    Folder,
}

/// [`LinkedConfigBinds`] for what the thread's folders hold. bwrap mounts
/// nothing over a link, so the folder that one is in stays read-only. Where that
/// is a folder the thread works in, nothing keeps the link in place, and no
/// command runs.
fn linked_config_binds(
    home: &str,
    project_root: &Path,
    policy: &SandboxPolicy,
) -> Result<LinkedConfigBinds> {
    let allowed = policy.fs.allow_write.iter().map(|root| root.as_path());
    // What the policy closes again, as Plan does the project, needs nothing.
    let denied = |root: &Path| {
        let denies = policy.fs.deny_write_within_allow.iter();
        denies
            .map(|p| p.as_path())
            .any(|deny| root.starts_with(deny))
    };
    let roots: Vec<PathBuf> = std::iter::once(project_root)
        .chain(allowed)
        .filter(|root| !denied(root))
        .filter_map(|root| root.canonicalize().ok())
        .collect();
    let mut binds = LinkedConfigBinds::default();
    for linked in crate::protected_folders::linked_configs(home) {
        let worktrees = |folder: &Path| folder.join(crate::defaults::KODA_WORKTREES_SUBDIR);
        // In Koda's own folder the thread works on it as its project.
        let project = |folder: &Path| {
            roots
                .iter()
                .any(|r| r.starts_with(folder) && !r.starts_with(worktrees(folder)))
        };
        let held = |path: &Path| roots.iter().any(|root| path.starts_with(root));
        let folder = linked.folder.iter().filter(|f| f.is_dir());
        binds.read_only.extend(
            folder
                .filter(|folder| held(folder) && !project(folder))
                .cloned(),
        );
        let missing = linked.closed.iter().find(|path| {
            path.symlink_metadata().is_err() && path.parent().is_some_and(Path::is_dir)
        });
        for path in linked.closed.iter().filter(|path| held(path)) {
            match path.symlink_metadata() {
                Ok(meta) if meta.is_symlink() => {
                    let within = path.parent().unwrap_or(path);
                    anyhow::ensure!(
                        !roots.iter().any(|root| root.starts_with(within)),
                        "Koda's config.toml is reached through the link {}, right in a folder that \
                         commands and file edits may write, and on Linux nothing keeps them from \
                         changing it. Start the thread in another folder, or put what the link \
                         leads to in its place.",
                        path.display()
                    );
                    binds.read_only.push(within.to_path_buf());
                }
                Ok(_) => binds.read_only.push(path.clone()),
                Err(_) if Some(path) == missing => {
                    let kind = match Some(path) == linked.closed.last() {
                        true => Placeholder::File,
                        false => Placeholder::Folder,
                    };
                    binds.placeholders.push((kind, path.clone()));
                }
                Err(_) => {}
            }
        }
    }
    // Nothing can be made in a read-only folder, a placeholder included.
    let LinkedConfigBinds {
        read_only,
        placeholders,
    } = &mut binds;
    placeholders.retain(|(_, path)| !read_only.iter().any(|folder| path.starts_with(folder)));
    Ok(binds)
}

/// The folders between one of `writable` and each of `paths`.
fn folders_above<'a>(
    paths: impl Iterator<Item = &'a PathBuf>,
    writable: &[PathBuf],
) -> std::collections::BTreeSet<PathBuf> {
    let roots: Vec<PathBuf> = writable
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect();
    let inside = |folder: &&Path| {
        roots
            .iter()
            .any(|root| *folder != root && folder.starts_with(root))
    };
    paths
        .flat_map(|path| path.ancestors().skip(1).take_while(inside))
        .map(Path::to_path_buf)
        .collect()
}

/// Whether `project_root` is in Koda's folder for worktrees.
fn in_koda_worktree(home: &str, project_root: &Path) -> bool {
    let real = project_root
        .canonicalize()
        .unwrap_or_else(|_| project_root.to_path_buf());
    crate::defaults::config_folders(home).iter().any(|config| {
        let worktrees = config
            .join(crate::defaults::KODA_CONFIG_SUBDIR)
            .join(crate::defaults::KODA_WORKTREES_SUBDIR);
        project_root.starts_with(&worktrees)
            || worktrees.canonicalize().is_ok_and(|w| real.starts_with(w))
    })
}

/// Koda's keys and sign-ins, hidden under an empty folder. After every bind,
/// since one of a folder above would show them again.
fn hide_koda_secrets(cmd: &mut Command, home: &str) {
    for config in crate::defaults::config_folders(home) {
        for rel in CREDENTIAL_CONFIG_FULL_DENY {
            // By its real path: bwrap mounts nothing over a link.
            if let Ok(p) = config.join(rel).canonicalize() {
                cmd.arg("--tmpfs").arg(p);
            }
        }
    }
}

/// Close Koda's shared server and the user's `screen` and `tmux` sessions to
/// the command ([`crate::server_socket`]), as Codex's
/// `append_daemon_socket_masks` closes its daemon: an empty folder nobody may
/// enter over each folder, and `/dev/null` over a socket somewhere else.
/// Applied last, so no other mount reopens them.
///
/// A mask needs something to cover, and a server or a session may start while
/// the command runs. So Koda's own folder is made first, wherever it keeps its
/// files, and the one `tmux` would make.
fn apply_socket_masks(cmd: &mut Command, home: &str) {
    use crate::server_socket::{folders, sessions, sockets, tmux_folder};
    use std::os::unix::fs::DirBuilderExt;
    for folder in folders(home).into_iter().chain([tmux_folder()]) {
        if folder.parent().is_some_and(Path::is_dir) {
            let _ = std::fs::DirBuilder::new().mode(0o700).create(&folder);
        }
    }
    let mut closed: Vec<PathBuf> = Vec::new();
    let paths = folders(home).into_iter().chain(sockets());
    for path in paths.chain(sessions(home)) {
        // By its real path, as above.
        let path = path.canonicalize().unwrap_or(path);
        if closed.iter().any(|above| path.starts_with(above)) {
            continue;
        }
        if path.is_dir() {
            cmd.args(["--perms", "000", "--tmpfs"]).arg(&path);
            cmd.arg("--remount-ro").arg(&path);
        } else if path.exists() {
            cmd.args(["--ro-bind", "/dev/null"]).arg(&path);
        } else {
            continue;
        }
        closed.push(path);
    }
}

/// Protect `.git/hooks/` and `.git/config` when `allow_git_config` is
/// false (the default, Gap 1 of #1072).
///
/// Strategy mirrors `PROTECTED_PROJECT_SUBDIRS` in [`base_cmd`]:
///
/// 1. **Pre-create** `.git/hooks/` and `.git/config` (idempotent on
///    existing repos, creates the structure on plain directories).
///    This is what closes the SEC-002 TOCTOU window (#1088): on a
///    pre-#1088 build, a sandbox call on a non-git directory could
///    `git init && git config core.fsmonitor 'evil'` mid-call,
///    persisting a poisoned config because the early-return path
///    skipped the bind-mounts entirely.
/// 2. Bind-mount `.git/hooks/` read-only — sandboxed commands can
///    see hook names (e.g. for `git log --decorate`) but cannot
///    create or overwrite them.
/// 3. Bind-mount `.git/config` read-only — `git config` writes from
///    inside the sandbox fail with EACCES regardless of whether the
///    repo existed at sandbox start.
///
/// **Trade-off**: `git init` inside the sandbox will fail when it
/// tries to write its initial `[core]` block to the read-only
/// `.git/config`. Callers that legitimately need to initialise a
/// repo inside the sandbox should set `policy.fs.allow_git_config =
/// true`, which skips this entire function. The seatbelt backend
/// achieves the same end-state via SBPL deny rules without the
/// pre-create dance (deny rules apply even to paths that don't
/// exist yet).
fn apply_git_config_deny(cmd: &mut Command, root: &str) {
    let git_dir = format!("{root}/.git");
    let hooks = format!("{git_dir}/hooks");
    let config = format!("{git_dir}/config");

    // Worktree handling (#1104): when `.git` is a regular file (the
    // `gitdir: <path>` pointer git uses for worktrees / submodules),
    // `create_dir_all(".git/hooks")` returns NotADirectory. Detect and
    // skip the deny dance — surfacing the case via tracing instead of
    // silently swallowing the error and letting bwrap crash later
    // with an opaque "source doesn't exist" at launch. The hardening
    // this layer provides is best-effort (the seatbelt backend covers
    // the same ground via deny rules); skipping it for the worktree
    // edge case is the right trade-off versus parsing the gitdir
    // pointer and chasing the real .git directory.
    // A shared temp root gets no `.git` of its own: Koda would then take
    // it for a git root, for every project under it.
    if is_shared_temp_root(Path::new(root)) && !Path::new(&git_dir).exists() {
        return;
    }
    if let Ok(meta) = std::fs::symlink_metadata(&git_dir)
        && meta.is_file()
    {
        tracing::warn!(
            target: "koda::sandbox",
            git_dir = %git_dir,
            "skipping apply_git_config_deny: .git is a file (worktree/submodule); \
             rely on seatbelt-style policy or set fs.allow_git_config=true"
        );
        return;
    }

    // Pre-create the hooks dir (this also creates `.git/` if missing).
    // `create_dir_all` is idempotent and never truncates existing
    // contents, so a real repo's hooks directory is preserved as-is.
    let _ = std::fs::create_dir_all(&hooks);

    // Pre-create `.git/config` only if it doesn't exist. Use
    // `create_new(true)` for an atomic "create-if-absent" — closes the
    // TOCTOU window between an existence check and the create call
    // (#1104). On a real repo with an existing config, `create_new`
    // fails with `AlreadyExists` without modifying the file (no mtime
    // touch, no truncation), which is exactly what we want. Any other
    // error we ignore for the same reason as below: the bind below
    // will surface a clear failure if anything is genuinely wrong.
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&config)
    {
        Ok(_) | Err(_) => {} // existing file or transient FS error
    }

    // If the create_dir_all above failed (e.g. parent unwritable),
    // both `hooks` and `config` may be absent and bwrap will fail at
    // launch with a clear "source doesn't exist" error — better than
    // silently leaving the TOCTOU window open by skipping the binds.
    // `.git` bound onto itself first, so it can't be moved aside and
    // replaced by one without these binds: the kernel refuses to rename a
    // mount point (EBUSY). Its read-only children go on top.
    if Path::new(&git_dir).is_dir() {
        cmd.args(["--bind", &git_dir, &git_dir]);
    }
    cmd.args(["--ro-bind", &hooks, &hooks]);
    cmd.args(["--ro-bind", &config, &config]);
}

/// How to start stage 2 inside the sandbox: a program, and the arguments
/// that come before the user command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage2Command {
    /// The executable bwrap runs.
    pub program: PathBuf,
    /// Arguments before the user command: [`crate::stage2::STAGE2_ARG1`]
    /// when the program is Koda's own binary, none for the helper binary.
    pub args: Vec<&'static str>,
}

impl Stage2Command {
    /// The standalone `koda-sandbox-stage2` binary at `path`.
    pub fn binary(path: PathBuf) -> Self {
        Self {
            program: path,
            args: Vec::new(),
        }
    }
}

/// Locate stage 2.
///
/// Resolution order:
///
/// 1. `KODA_SANDBOX_STAGE2_BIN` env var — explicit override (e2e tests).
/// 2. `CARGO_BIN_EXE_koda-sandbox-stage2` — Cargo sets this for
///    integration tests *of this same crate*.
/// 3. The running executable, when its `main` called
///    [`crate::dispatch_helpers`]: Koda's own binary runs stage 2 when its
///    first argument is [`crate::stage2::STAGE2_ARG1`], as Codex's binary
///    runs its Linux sandbox helper (its `arg0` crate). This is how an
///    installed Koda finds it, however it was installed: the release
///    archives and `cargo install koda-cli` carry only `koda`.
/// 4. The standalone helper binary, for a program that didn't call it
///    (a test binary): see [`stage2_binary_from`].
pub fn stage2_command() -> Result<Stage2Command> {
    // Read env once at the boundary; delegate the rest to the pure
    // resolver below. This keeps the env-binding surface tiny (and
    // testable independently of the discovery logic).
    let override_path = std::env::var(STAGE2_BIN_ENV_KEY)
        .ok()
        .or_else(|| std::env::var("CARGO_BIN_EXE_koda-sandbox-stage2").ok());
    stage2_command_from(override_path.as_deref().map(Path::new), crate::helper_exe())
}

/// Pure-logic core of [`stage2_command`]: an explicit override first, then
/// `helper_exe` (the executable that dispatches helpers, if any), then the
/// standalone binary.
pub fn stage2_command_from(
    env_override: Option<&Path>,
    helper_exe: Option<&Path>,
) -> Result<Stage2Command> {
    if env_override.is_none()
        && let Some(exe) = helper_exe
    {
        return Ok(Stage2Command {
            program: exe.to_path_buf(),
            args: vec![crate::stage2::STAGE2_ARG1],
        });
    }
    stage2_binary_from(env_override).map(Stage2Command::binary)
}

/// The standalone `koda-sandbox-stage2` binary: `env_override` if given,
/// else next to the current executable or in Cargo's profile directory
/// (see `cargo_profile_dir`).
///
/// Extracted in #1109 F1 so tests can exercise the override branch
/// without `unsafe { std::env::set_var }` (UB in Rust 2024 when other
/// threads concurrently read env). Tests pass the override path
/// explicitly; the env-binding wrapper above remains 3 trivial lines
/// not worth a dedicated test.
pub fn stage2_binary_from(env_override: Option<&std::path::Path>) -> Result<PathBuf> {
    if let Some(p) = env_override {
        return Ok(p.to_path_buf());
    }
    let exe = std::env::current_exe().context("locate koda executable")?;

    let mut sibling = exe.clone();
    sibling.set_file_name("koda-sandbox-stage2");
    if sibling.exists() {
        return Ok(sibling);
    }

    if let Some(profile) = crate::cargo_profile_dir(&exe) {
        let cargo_built = profile.join("koda-sandbox-stage2");
        if cargo_built.exists() {
            return Ok(cargo_built);
        }
    }

    anyhow::bail!(
        "koda-sandbox-stage2 not found next to {}; set {STAGE2_BIN_ENV_KEY} to override",
        sibling.display()
    )
}

/// Probe whether the bwrap backend is functional. Cached.
///
/// Just checking `bwrap --version` is insufficient: bwrap may be installed
/// but unable to create sandboxes (e.g. GitHub Actions runners lack
/// unprivileged user namespaces → "setting up uid map: Permission denied").
/// Run a real sandboxed command to verify, in the namespaces every command
/// gets.
pub fn is_available() -> bool {
    use std::sync::OnceLock;
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        std::process::Command::new("bwrap")
            .args(["--ro-bind", "/", "/"])
            .args(NAMESPACES)
            .args(["--", "true"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// Whether a sandbox here can have a `/proc` of its own. Cached.
///
/// The kernel refuses a new one in a container whose `/proc` is masked, as
/// Docker's is, and bwrap then runs nothing. Codex tries it first and leaves
/// `--proc` off there (`preflight_proc_mount_support`): the command sees the
/// container's `/proc`, read-only, and still has its own PID namespace, so
/// it can signal none of the processes listed. Any other failure of the try
/// leaves `--proc` on.
fn can_mount_proc() -> bool {
    use std::sync::OnceLock;
    static CAN_MOUNT: OnceLock<bool> = OnceLock::new();
    *CAN_MOUNT.get_or_init(|| !is_proc_mount_failure(&try_proc_mount()))
}

/// What bwrap says when it runs `true` with a `/proc` of its own: nothing
/// when that works.
fn try_proc_mount() -> String {
    let tried = std::process::Command::new("bwrap")
        .args(["--ro-bind", "/", "/"])
        .args(NAMESPACES)
        .args(["--proc", "/proc", "--", "true"])
        .stdin(std::process::Stdio::null())
        .output();
    match tried {
        Ok(output) => String::from_utf8_lossy(&output.stderr).into_owned(),
        Err(error) => error.to_string(),
    }
}

/// Whether `stderr` is bwrap saying it couldn't mount `/proc`. Any other
/// failure isn't about `/proc`, and shows when the command runs. bwrap
/// before 0.12 names the path under `/newroot`.
fn is_proc_mount_failure(stderr: &str) -> bool {
    stderr.lines().any(|line| {
        line.split_once("Can't mount proc on ")
            .and_then(|(_, rest)| rest.split_once(": "))
            .is_some_and(|(path, why)| {
                matches!(path, "/proc" | "/newroot/proc")
                    && matches!(
                        why,
                        "Invalid argument" | "Operation not permitted" | "Permission denied"
                    )
            })
    })
}

/// `$TMPDIR` when it names a directory of its own: absolute, existing, and
/// not `$HOME` or a folder holding it (`TMPDIR=/` mustn't make everything
/// writable).
fn tmpdir(home: &str) -> Option<PathBuf> {
    let raw = PathBuf::from(std::env::var_os("TMPDIR")?);
    if !raw.is_absolute() {
        return None;
    }
    let dir = raw.canonicalize().ok().filter(|p| p.is_dir())?;
    let home = Path::new(home)
        .canonicalize()
        .unwrap_or_else(|_| home.into());
    (!home.starts_with(&dir)).then_some(dir)
}

/// Build a bwrap `Command` with the base project-mode filesystem view.
///
/// Returns `(cmd, home)` with everything set up *except* the final
/// `-- sh -c command` terminator — callers add that (plus any extra mounts
/// for strict mode) before spawning.
/// Whether `root` is a temp directory everyone's files live under (`/tmp`,
/// `/var/tmp`, `$TMPDIR`), as opposed to a folder in one. Koda pre-creates
/// `.git/` and `.koda/` folders in a project root to mount them read-only;
/// in a shared temp root they would make it look like a git root, and a
/// Koda project, to everything under it. A project rooted there gives up
/// that protection for paths that don't exist yet.
fn is_shared_temp_root(root: &Path) -> bool {
    let shared = [
        Path::new("/tmp").to_path_buf(),
        Path::new("/var/tmp").to_path_buf(),
        std::env::temp_dir(),
    ];
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    shared
        .iter()
        .any(|dir| dir == root || dir.canonicalize().is_ok_and(|dir| dir == canonical))
}

/// The folders between one of `writable` and a path [`apply_socket_masks`]
/// closes, outermost first. Bound over themselves, as mount points, they can't be
/// renamed: a command in a project that holds Koda's folder could otherwise
/// move it, and the next command's mask would cover a path with nothing in
/// it. Codex has no such folders, since its daemon's is in `/tmp` itself.
fn server_folder_pins(writable: &[PathBuf], home: &str) -> Vec<PathBuf> {
    let roots: Vec<PathBuf> = writable
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect();
    let mut pins = std::collections::BTreeSet::new();
    let closed = crate::server_socket::folders(home)
        .into_iter()
        .chain(crate::server_socket::sockets())
        .chain(crate::server_socket::sessions(home));
    for path in closed {
        for folder in path.ancestors().skip(1) {
            let inside = |root: &PathBuf| folder != root && folder.starts_with(root);
            if folder.is_dir() && roots.iter().any(inside) {
                pins.insert(folder.to_path_buf());
            }
        }
    }
    // Sorted, so a folder comes before what is in it.
    pins.into_iter().collect()
}

fn base_cmd(project_root: &Path) -> (Command, String) {
    let root = project_root.to_string_lossy().into_owned();
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());

    // Strategy: bind the whole root filesystem read-only, then add
    // read-write binds for Codex's writable roots: the project, `/tmp` and
    // `$TMPDIR`. Package caches in the home folder (`~/.cargo`, `~/.npm`,
    // `~/.cache`) stay read-only, as in Codex: a command could otherwise
    // plant a binary in `~/.cargo/bin` or change `~/.cargo/config.toml`.
    let mut cmd = Command::new("bwrap");
    cmd.args(["--ro-bind", "/", "/"]);
    cmd.args(["--bind", &root, &root]);
    cmd.args(["--bind", "/tmp", "/tmp"]);
    if let Some(tmpdir) = tmpdir(&home) {
        cmd.arg("--bind").arg(&tmpdir).arg(&tmpdir);
    }
    // As in Codex: bwrap run by root would leave the command the capabilities
    // to undo its mounts.
    cmd.args(NAMESPACES)
        .args(["--cap-drop", "ALL", "--dev", "/dev"]);
    if can_mount_proc() {
        cmd.args(["--proc", "/proc"]);
    }

    // Deny writes to protected project subdirs (.koda/agents, .koda/skills),
    // bound read-only by `apply_koda_protection` (CC parity #844).
    // Pre-create if absent so bwrap has a mountpoint — otherwise a sandboxed
    // command could `mkdir -p` and write agent definitions.
    // Not in a shared temp root, which would leave `.koda/` in `/tmp` for
    // every project under it to find.
    let shared_temp = is_shared_temp_root(project_root);
    for rel in PROTECTED_PROJECT_SUBDIRS {
        let p = format!("{root}/{rel}");
        if !shared_temp {
            let _ = std::fs::create_dir_all(&p);
        }
    }

    (cmd, home)
}

/// Bind `.koda` onto itself and its agents and skills read-only. After the
/// policy overlay: a later `--bind` of the project, which every thread's
/// policy has, mounts the project's folder again over these binds and makes
/// the folders writable, as it did `.git/config` before SEC-001.
fn apply_koda_protection(cmd: &mut Command, project_root: &Path, policy: &SandboxPolicy) {
    let root = project_root.to_string_lossy();
    // `.koda` bound onto itself, so it can't be moved aside and replaced:
    // the kernel refuses to rename a mount point (EBUSY). Read-only where
    // the policy denies writes above it, as Plan does the whole project,
    // since this bind comes after that deny.
    let koda = format!("{root}/.koda");
    if Path::new(&koda).is_dir() {
        let real = Path::new(&koda).canonicalize().ok();
        let denied = policy.fs.deny_write_within_allow.iter().any(|p| {
            Path::new(&koda).starts_with(p.as_path())
                || real.as_ref().is_some_and(|r| r.starts_with(p.as_path()))
        });
        let bind = if denied { "--ro-bind" } else { "--bind" };
        cmd.args([bind, &koda, &koda]);
    }
    for rel in PROTECTED_PROJECT_SUBDIRS {
        let p = format!("{root}/{rel}");
        if Path::new(&p).exists() {
            cmd.args(["--ro-bind", &p, &p]);
        }
    }
}

/// The binds of `policy.fs.*` that open folders, each one bwrap option with its
/// paths. None for an empty policy.
fn opening_args(policy: &SandboxPolicy) -> Vec<Vec<String>> {
    let fs = &policy.fs;
    let text = |p: &crate::policy::PathPattern| p.as_path().to_string_lossy().into_owned();
    let mut out = Vec::new();
    // Widen the writable set.
    for p in &fs.allow_write {
        out.push(vec!["--bind".to_string(), text(p), text(p)]);
    }
    out
}

/// The binds that protect specific spots inside the writable set, to go after
/// everything that opens a folder ([`opening_args`]).
fn closing_args(policy: &SandboxPolicy) -> Vec<Vec<String>> {
    let denied = policy.fs.deny_write_within_allow.iter();
    denied
        .map(|p| p.as_path().to_string_lossy().into_owned())
        .map(|path| vec!["--ro-bind".to_string(), path.clone(), path])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `policy` alone adds, in the order a command gets it.
    fn policy_args(policy: &SandboxPolicy) -> Vec<Vec<String>> {
        let mut args = opening_args(policy);
        args.extend(closing_args(policy));
        args
    }

    #[test]
    fn shared_temp_roots_are_told_from_folders_in_them() {
        assert!(is_shared_temp_root(Path::new("/tmp")));
        assert!(is_shared_temp_root(Path::new("/tmp/")));
        assert!(is_shared_temp_root(Path::new("/var/tmp")));
        assert!(is_shared_temp_root(&std::env::temp_dir()));
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_shared_temp_root(dir.path()));
    }

    /// A command whose project root is `/tmp` itself must not leave `.git/`
    /// or `.koda/` there: Koda would take `/tmp` for a git root, and every
    /// project under it would load the wrong instructions. A test once did
    /// exactly that on every Linux run.
    #[test]
    fn a_shared_temp_root_gets_no_git_or_koda_folders() {
        if !is_available() {
            crate::skip_test(format_args!("bwrap not available; skipping"));
            return;
        }
        let tmp = Path::new("/tmp");
        let made = [".git", ".koda"].map(|d| tmp.join(d));
        if made.iter().any(|p| p.exists()) {
            eprintln!("skip: /tmp already holds .git or .koda from an earlier run");
            return;
        }
        let cmd = build_command("true", tmp, &SandboxPolicy::strict_default()).unwrap();
        for path in &made {
            assert!(!path.exists(), "{} was created", path.display());
        }
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            !args
                .iter()
                .any(|a| a.starts_with("/tmp/.git") || a.starts_with("/tmp/.koda")),
            "{args:?}"
        );
    }

    /// Where `/proc` is masked, as Docker masks a container's, the kernel
    /// refuses a sandbox a `/proc` of its own, and bwrap then runs nothing.
    /// A command still runs there, in a PID namespace of its own.
    ///
    /// The test runs itself again with such a `/proc`. It makes one with
    /// `unshare` and `mount`, not bwrap: Ubuntu's AppArmor profile for bwrap
    /// can keep what runs in a sandbox from making another.
    #[test]
    fn a_command_runs_where_proc_is_masked() {
        const INSIDE: &str = "KODA_TEST_MASKED_PROC";
        if std::env::var_os(INSIDE).is_some() {
            let said = try_proc_mount();
            assert!(is_proc_mount_failure(&said), "/proc isn't masked: {said:?}");
            let own = std::fs::read_link("/proc/self/ns/pid").unwrap();
            let dir = tempfile::tempdir().unwrap();
            let script = "readlink /proc/self/ns/pid";
            let mut cmd =
                build_command(script, dir.path(), &SandboxPolicy::strict_default()).unwrap();
            let out = cmd.as_std_mut().output().unwrap();
            let namespace = String::from_utf8_lossy(&out.stdout);
            assert!(namespace.starts_with("pid:["), "{out:?}");
            assert_ne!(namespace.trim_end(), own.to_string_lossy());
            println!("ran inside");
            return;
        }
        if !is_available() {
            crate::skip_test(format_args!("bwrap not available; skipping"));
            return;
        }
        // Every `/proc` there is, since one left whole allows a new one: LXC
        // keeps a second under `/dev/.lxc`.
        let mask = "grep ' - proc ' /proc/self/mountinfo | cut -d' ' -f5 \
                    | while read -r proc; do mount -t tmpfs none \"$proc/fs\" || exit; done \
                    && exec \"$@\"";
        let out = std::process::Command::new("unshare")
            .args(["--user", "--map-root-user", "--mount"])
            .args(["sh", "-c", mask, "sh"])
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "bwrap::tests::a_command_runs_where_proc_is_masked",
            ])
            .arg("--nocapture")
            .env(INSIDE, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && said.contains("ran inside"),
            "{out:?}"
        );
    }

    #[test]
    fn only_a_refused_proc_mount_leaves_the_proc_mount_out() {
        for (stderr, refused) in [
            (
                "bwrap: Can't mount proc on /newroot/proc: Operation not permitted\n",
                true,
            ),
            (
                "bwrap: Can't mount proc on /proc: Operation not permitted\n",
                true,
            ),
            (
                "warning\nbwrap: Can't mount proc on /proc: Permission denied\n",
                true,
            ),
            (
                "bwrap: Can't mount proc on /proc: No such file or directory\n",
                false,
            ),
            (
                "bwrap: Can't mount devpts on /newroot/dev/pts: Permission denied\n",
                false,
            ),
            ("bwrap: setting up uid map: Permission denied\n", false),
            ("", false),
        ] {
            assert_eq!(is_proc_mount_failure(stderr), refused, "{stderr}");
        }
    }

    #[test]
    fn policy_args_empty_for_default_policy() {
        let args = policy_args(&SandboxPolicy::strict_default());
        assert!(args.is_empty(), "default policy must add zero args");
    }

    #[test]
    fn policy_args_render_allow_write_as_bind() {
        let mut policy = SandboxPolicy::strict_default();
        policy.fs.allow_write = vec!["/work".into()];
        let args = policy_args(&policy);
        assert_eq!(args.len(), 1);
        assert_eq!(args[0], vec!["--bind", "/work", "/work"]);
    }

    #[test]
    fn policy_args_render_deny_write_within_as_ro_bind() {
        let mut policy = SandboxPolicy::strict_default();
        policy.fs.deny_write_within_allow = vec!["/work/.git/config".into()];
        let args = policy_args(&policy);
        assert_eq!(args.len(), 1);
        assert_eq!(
            args[0],
            vec!["--ro-bind", "/work/.git/config", "/work/.git/config"]
        );
    }

    #[test]
    fn policy_args_emit_layers_in_correct_order() {
        // Mount-shadowing semantics: deeper / later mounts override the
        // earlier ones for the same prefix. So we emit broad rules first,
        // narrower carve-outs second.
        let mut policy = SandboxPolicy::strict_default();
        policy.fs.allow_write = vec!["/work".into()];
        policy.fs.deny_write_within_allow = vec!["/work/.git".into()];

        let args = policy_args(&policy);
        assert_eq!(args.len(), 2);
        assert_eq!(args[0][0], "--bind"); // allow_write
        assert_eq!(args[1][0], "--ro-bind"); // deny_write_within_allow
    }

    /// Phase 3c.1.d contract: the proxied build path adds the network
    /// isolation flags, the UDS bind-mount, and replaces the `sh -c`
    /// terminator with the stage 2 helper.
    #[test]
    fn build_command_with_proxy_adds_unshare_and_stage2() {
        if !is_available() {
            crate::skip_test(format_args!("bwrap not available; skipping"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let uds = dir.path().join("bridge.sock");
        std::fs::write(&uds, b"placeholder").unwrap();
        let stage2 = dir.path().join("koda-sandbox-stage2");
        std::fs::write(&stage2, b"#!/bin/sh\n").unwrap();
        let stage2 = Stage2Command::binary(stage2);

        let cmd = build_command_with_proxy(
            "echo hi",
            dir.path(),
            &SandboxPolicy::strict_default(),
            12345,
            &uds,
            &stage2,
            &crate::Loopback::default(),
        )
        .unwrap();

        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();

        // Network isolation flags must appear.
        assert!(
            args.iter().any(|a| a == "--unshare-net"),
            "--unshare-net missing"
        );
        assert!(
            args.iter().any(|a| a == "--unshare-user"),
            "--unshare-user missing"
        );
        assert!(
            args.iter().any(|a| a == "--unshare-pid"),
            "--unshare-pid missing"
        );
        assert!(
            args.iter().any(|a| a == "--unshare-ipc"),
            "--unshare-ipc missing"
        );
        assert!(
            args.windows(2).any(|pair| pair == ["--cap-drop", "ALL"]),
            "--cap-drop ALL missing"
        );

        // Koda's shared server stays closed behind the proxy too.
        let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
        for folder in crate::server_socket::folders(&home) {
            let folder = folder.to_string_lossy().to_string();
            assert!(
                !Path::new(&folder).is_dir()
                    || args
                        .windows(2)
                        .any(|w| w[0] == "--remount-ro" && w[1] == folder),
                "{folder} isn't masked: {args:?}"
            );
        }

        // UDS bind-mount must reference the host path on both sides.
        let uds_str = uds.to_string_lossy().to_string();
        let bind_idx = args
            .windows(3)
            .position(|w| w[0] == "--bind" && w[1] == uds_str && w[2] == uds_str)
            .expect("--bind <uds> <uds> missing");
        // Should appear *after* --unshare-net so the path resolves
        // inside the new mount namespace bwrap creates.
        let unshare_idx = args.iter().position(|a| a == "--unshare-net").unwrap();
        assert!(
            bind_idx > unshare_idx,
            "--bind UDS must follow --unshare-net (got bind@{bind_idx} unshare@{unshare_idx})"
        );

        // Terminator: -- <stage 2 program> sh -c "echo hi".
        let dash_dash = args.iter().rposition(|a| a == "--").expect("-- missing");
        assert_eq!(args[dash_dash + 1], stage2.program.to_string_lossy());
        assert_eq!(args[dash_dash + 2], "sh");
        assert_eq!(args[dash_dash + 3], "-c");
        assert_eq!(args[dash_dash + 4], "echo hi");
    }

    /// Companion: env vars are set on the parent Command so they
    /// propagate to the bwrap child (and through to stage 2).
    #[test]
    fn build_command_with_proxy_sets_stage2_env_vars() {
        if !is_available() {
            crate::skip_test(format_args!("bwrap not available; skipping"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let uds = dir.path().join("bridge.sock");
        std::fs::write(&uds, b"placeholder").unwrap();
        let stage2 = dir.path().join("koda-sandbox-stage2");
        std::fs::write(&stage2, b"#!/bin/sh\n").unwrap();
        let stage2 = Stage2Command::binary(stage2);

        let cmd = build_command_with_proxy(
            "true",
            dir.path(),
            &SandboxPolicy::strict_default(),
            54321,
            &uds,
            &stage2,
            &crate::Loopback::default(),
        )
        .unwrap();

        let envs: std::collections::HashMap<String, String> = cmd
            .as_std()
            .get_envs()
            .filter_map(|(k, v)| {
                Some((
                    k.to_string_lossy().to_string(),
                    v?.to_string_lossy().to_string(),
                ))
            })
            .collect();

        assert_eq!(
            envs.get(crate::bwrap_proxy::STAGE2_UDS_ENV_KEY),
            Some(&uds.to_string_lossy().to_string()),
            "stage 2 must learn the UDS path via env"
        );
        let rewrite = envs
            .get(crate::bwrap_proxy::STAGE2_REWRITE_KEYS_ENV_KEY)
            .expect("stage 2 rewrite-keys env missing");
        // All six proxy env keys (upper + lower) must be in the list,
        // matching what proxy::env::proxy_env_vars emits. Otherwise
        // stage 2 would leave some keys pointing at the host port.
        for key in [
            "HTTPS_PROXY",
            "HTTP_PROXY",
            "ALL_PROXY",
            "https_proxy",
            "http_proxy",
            "all_proxy",
        ] {
            assert!(
                rewrite.split(',').any(|k| k == key),
                "rewrite key {key} missing from {rewrite}"
            );
        }
    }

    /// Pinned: stage 2 binary discovery honors the override path
    /// before falling back to current_exe sibling lookup. E2E tests
    /// rely on this.
    ///
    /// **#1109 F1**: was `unsafe { std::env::set_var(...) }` which
    /// is UB in Rust 2024 if any other test in the same binary
    /// reads env concurrently. Now exercises the pure resolver
    /// directly — no env mutation, no UB risk.
    #[test]
    fn stage2_binary_respects_env_override() {
        let p = stage2_binary_from(Some(std::path::Path::new("/tmp/fake-stage2"))).unwrap();
        assert_eq!(p, std::path::PathBuf::from("/tmp/fake-stage2"));
    }

    /// An installed Koda runs stage 2 from its own binary, marked by its
    /// first argument; an explicit override still wins, and a program that
    /// dispatches no helpers gets the standalone binary.
    #[test]
    fn stage2_runs_from_koda_s_own_binary_when_it_dispatches_helpers() {
        let koda = Path::new("/opt/koda/bin/koda");
        assert_eq!(
            stage2_command_from(None, Some(koda)).unwrap(),
            Stage2Command {
                program: koda.to_path_buf(),
                args: vec![crate::stage2::STAGE2_ARG1],
            }
        );
        let fake = Path::new("/tmp/fake-stage2");
        assert_eq!(
            stage2_command_from(Some(fake), Some(koda)).unwrap(),
            Stage2Command::binary(fake.to_path_buf())
        );
        assert_eq!(
            stage2_command_from(Some(fake), None).unwrap(),
            Stage2Command::binary(fake.to_path_buf())
        );
    }

    // ── Gap 1 of #1072: apply_git_config_deny ──────────────

    /// SEC-002 / #1088: even on plain (non-git) directories, the
    /// function pre-creates `.git/hooks/` and `.git/config` and binds
    /// them read-only. This closes the TOCTOU window where a sandbox
    /// call could `git init && git config core.fsmonitor 'evil'` and
    /// persist a poisoned config in a single invocation.
    #[test]
    fn git_config_deny_pre_creates_for_non_git_dir_to_close_toctou() {
        let dir = tempfile::tempdir().unwrap();
        // Confirm the precondition: no .git/ initially.
        assert!(
            !dir.path().join(".git").exists(),
            "precondition: tempdir should not be a git repo"
        );

        let mut cmd = Command::new("true");
        let root = dir.path().to_string_lossy();
        apply_git_config_deny(&mut cmd, &root);

        // Side effect: .git/hooks/ and .git/config now exist on disk
        // (pre-creation is required so the ro-bind has a source).
        assert!(
            dir.path().join(".git/hooks").is_dir(),
            "hooks dir must be pre-created to give the bind-mount a source"
        );
        assert!(
            dir.path().join(".git/config").is_file(),
            "config file must be pre-created (empty) to close SEC-002"
        );
        assert_eq!(
            std::fs::read(dir.path().join(".git/config")).unwrap().len(),
            0,
            "pre-created config must be empty (a valid git config = use defaults)"
        );

        // The bind-mount args must reference both .git/hooks and .git/config.
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.windows(3)
                .any(|w| { w[0] == "--ro-bind" && w[1].ends_with("/.git/hooks") }),
            "hooks ro-bind must be present even on a fresh dir: {args:?}"
        );
        assert!(
            args.windows(3)
                .any(|w| { w[0] == "--ro-bind" && w[1].ends_with("/.git/config") }),
            "config ro-bind must be present even on a fresh dir: {args:?}"
        );
    }

    /// Once `.git/` exists, the hooks directory is pre-created and
    /// bound read-only, and the config file (when present) is also
    /// bound read-only.
    #[test]
    fn git_config_deny_adds_ro_bind_for_existing_git_dir() {
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path().join(".git");
        std::fs::create_dir_all(git.join("hooks")).unwrap();
        std::fs::write(git.join("config"), b"[core]\n").unwrap();

        let mut cmd = Command::new("true");
        let root = dir.path().to_string_lossy();
        apply_git_config_deny(&mut cmd, &root);

        // Existing config must NOT be truncated.
        assert_eq!(
            std::fs::read(dir.path().join(".git/config")).unwrap(),
            b"[core]\n",
            "pre-existing config contents must be preserved"
        );

        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        // Should see --ro-bind for hooks and --ro-bind for config.
        assert!(
            args.windows(3)
                .any(|w| { w[0] == "--ro-bind" && w[1].ends_with("/.git/hooks") }),
            "hooks directory must be ro-bound: {args:?}"
        );
        assert!(
            args.windows(3)
                .any(|w| { w[0] == "--ro-bind" && w[1].ends_with("/.git/config") }),
            "git config file must be ro-bound when it exists: {args:?}"
        );
    }

    /// When `allow_git_config` is explicitly set, `build_command`
    /// must NOT add the ro-bind mounts.
    #[test]
    fn build_command_skips_git_deny_when_allowed() {
        if !is_available() {
            crate::skip_test(format_args!("bwrap not available; skipping"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // Create a .git dir so `apply_git_config_deny` would fire if
        // incorrectly called.
        std::fs::create_dir_all(dir.path().join(".git/hooks")).unwrap();
        let mut policy = SandboxPolicy::strict_default();
        policy.fs.allow_git_config = true;
        let cmd = build_command("true", dir.path(), &policy).unwrap();
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let has_hooks_ro_bind = args
            .windows(3)
            .any(|w| w[0] == "--ro-bind" && w[1].ends_with("/.git/hooks"));
        assert!(
            !has_hooks_ro_bind,
            "allow_git_config=true must not add ro-bind for .git/hooks"
        );
    }

    /// **#1104**: when `.git` is a regular file (the `gitdir: ...`
    /// pointer used by git worktrees / submodules), the deny dance
    /// must skip cleanly instead of (a) silently swallowing
    /// `NotADirectory` and (b) causing bwrap to crash later with
    /// "source doesn't exist".
    #[test]
    fn git_config_deny_skips_worktree_gitdir_pointer() {
        let dir = tempfile::tempdir().unwrap();
        // Worktree shape: .git is a file, not a directory.
        std::fs::write(
            dir.path().join(".git"),
            b"gitdir: /some/main/.git/worktrees/my-wt\n",
        )
        .unwrap();

        let mut cmd = Command::new("true");
        let root = dir.path().to_string_lossy();
        apply_git_config_deny(&mut cmd, &root);

        // The .git file must remain a file (we didn't try to convert
        // it into a directory or otherwise touch it).
        assert!(
            std::fs::symlink_metadata(dir.path().join(".git"))
                .unwrap()
                .is_file(),
            ".git file must remain unchanged"
        );

        // No --ro-bind for hooks/config should have been added.
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.is_empty(),
            "worktree case must add zero bind args (got: {args:?})"
        );
    }

    /// **#1104**: the TOCTOU fix uses `create_new(true)` which fails
    /// atomically on existing files — verify the existing config's
    /// mtime is not bumped (the property the original existence-check
    /// guard was protecting). Sleep-free: compare snapshots taken
    /// before/after the call.
    #[test]
    fn git_config_deny_preserves_existing_config_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path().join(".git");
        std::fs::create_dir_all(git.join("hooks")).unwrap();
        let config = git.join("config");
        std::fs::write(&config, b"[core]\nexisting=yes\n").unwrap();
        let before = std::fs::metadata(&config).unwrap().modified().unwrap();

        let mut cmd = Command::new("true");
        let root = dir.path().to_string_lossy();
        apply_git_config_deny(&mut cmd, &root);

        let after = std::fs::metadata(&config).unwrap().modified().unwrap();
        assert_eq!(
            before, after,
            "existing git config mtime must not be touched (TOCTOU fix invariant)"
        );
        // And contents must be byte-identical.
        assert_eq!(
            std::fs::read(&config).unwrap(),
            b"[core]\nexisting=yes\n",
            "contents must be unchanged"
        );
    }

    /// A closed folder with an open one in it, as bwrap is told: covered, then
    /// what is open mounted into it, then read-only. What a command could move
    /// is a mount of its own.
    #[test]
    fn closed_folders_are_covered_and_what_is_open_comes_back() {
        if !is_available() {
            crate::skip_test(format_args!("bwrap not available; skipping"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("private/work")).unwrap();
        std::fs::write(root.join("secret.md"), "x").unwrap();
        std::fs::write(root.join("settings"), "x").unwrap();
        let mut policy = SandboxPolicy::default();
        let fs = &mut policy.fs;
        fs.deny_read = ["private", "secret.md", "gone"]
            .map(|p| root.join(p).into())
            .into();
        fs.allow_read_within_deny = vec![root.join("private/work").into()];
        fs.held = vec![root.join("settings").into()];
        let at = |name: &str| root.join(name).to_string_lossy().into_owned();
        for cmd in [
            build_command("true", &root, &policy).unwrap(),
            build_outside("true", &root, &policy).unwrap(),
        ] {
            let args: Vec<_> = cmd
                .as_std()
                .get_args()
                .map(|a| a.to_string_lossy())
                .collect();
            let place = |wanted: &[&str]| {
                let found = args.windows(wanted.len()).rposition(|part| part == wanted);
                found.unwrap_or_else(|| panic!("{wanted:?} in {args:?}"))
            };
            let covered = place(&["--tmpfs", &at("private")]);
            let work = at("private/work");
            let opened = place(&[&work, &work]);
            let closed = place(&["--remount-ro", &at("private")]);
            assert!(covered < opened && opened < closed, "{args:?}");
            place(&["--ro-bind", "/dev/null", &at("secret.md")]);
            place(&["--ro-bind", &at("settings"), &at("settings")]);
            assert!(!args.iter().any(|arg| *arg == at("gone")), "{args:?}");
        }
    }

    /// Nothing holds a link on Linux, so one that leads to a closed folder stops
    /// the command, and the message names it.
    #[test]
    fn a_link_that_could_be_replaced_stops_the_command() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("real")).unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(root.join("real"), &link).unwrap();
        let mut policy = SandboxPolicy::default();
        policy.fs.deny_read = vec![root.join("real").into()];
        policy.fs.held = vec![link.clone().into()];
        let refused = build_outside("true", &root, &policy)
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains(&format!("The link {}", link.display())),
            "{refused}"
        );
    }

    /// An option whose values aren't known would hide a mount.
    #[test]
    fn an_unknown_option_closes_nothing_quietly() {
        let mut cmd = Command::new("bwrap");
        cmd.args(["--symlink", "a", "b"]);
        assert!(mounts_of(&cmd).is_err());
    }
}
