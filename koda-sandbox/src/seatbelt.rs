//! macOS Seatbelt (`sandbox-exec`) backend.
//!
//! Generates a Scheme-syntax sandbox profile and spawns commands via
//! `sandbox-exec -p <profile> sh -c <cmd>`.
//!
//! The profile is the [`crate::defaults`] baseline with the
//! [`crate::policy::SandboxPolicy`]'s rules on top, in two layers (deny +
//! allow-within / allow + deny-within). What it refuses is read from the
//! command's stderr ([`crate::monitor`]).
//!
//! ## Profile-passing strategy
//!
//! Passing the profile via `-p` (inline) avoids a tempfile and its
//! associated race window — a lesson from Gemini CLI's earlier
//! implementation which used `-f <tempfile>` and had to clean up on every
//! command.

#![cfg(target_os = "macos")]

use crate::defaults::{
    CREDENTIAL_CONFIG_FULL_DENY, CREDENTIAL_CONFIG_SUBDIRS, CREDENTIAL_FILES, CREDENTIAL_SUBDIRS,
};
use crate::policy::SandboxPolicy;
use anyhow::Result;
use std::path::{Path, PathBuf};
use tokio::process::Command;

/// Only the `sandbox-exec` in `/usr/bin`, never one found on `PATH`, which a
/// project or an earlier command could have put a fake first in: Codex's
/// `MACOS_PATH_TO_SEATBELT_EXECUTABLE`. Changing `/usr/bin` takes root.
pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Build a `sandbox-exec` Command for the given command + project root.
///
/// The profile is composed in layers, last-match-wins:
///   1. Baseline (`build_profile_string`)         — broad reads + project writes
///   2. Hardcoded denies (credential dirs, git's settings)
///   3. Policy overlay (`policy_overlay_rules`)   — caller-supplied rules
///   4. What no policy opens: the project's agents and skills, and moving the
///      folders above them
pub fn build_command(
    command: &str,
    project_root: &Path,
    policy: &SandboxPolicy,
) -> Result<Command> {
    build_command_inner(command, project_root, policy, None, &[])
}

/// Build a sandboxed `sandbox-exec` command with proxied egress.
///
/// Same as [`build_command`] but uses [`build_proxied_profile_string`]
/// instead of the open-network baseline: every TCP outbound is denied
/// except connections to `127.0.0.1:proxy_port` (the egress proxy).
/// Pair with [`crate::proxy::proxy_env_vars`], which point the command at it.
///
/// `allow_local_binding` corresponds to `policy.net.allow_local_binding`
/// (when that field exists — today it's a hardcoded `false` until the
/// `NetPolicy` schema gains the field). Pass `false` for the strict default.
///
/// `weaker_macos_isolation` (Phase 3e of #934) corresponds to
/// `policy.net.weaker_macos_isolation`. When `true`, the proxied profile
/// also permits mach-lookups to Apple's system `trustd` daemon; the
/// per-user `trustd.agent` is in the default list, as in Codex. Off by
/// default — leaks a small amount of metadata to Apple's daemons but
/// doesn't widen the network egress surface.
pub fn build_command_with_proxy(
    command: &str,
    project_root: &Path,
    policy: &SandboxPolicy,
    proxy_port: u16,
    allow_local_binding: bool,
    weaker_macos_isolation: bool,
) -> Result<Command> {
    build_command_with_proxy_and_loopback(
        command,
        project_root,
        policy,
        proxy_port,
        allow_local_binding,
        weaker_macos_isolation,
        &[],
    )
}

/// [`build_command_with_proxy`], plus direct connections to `loopback_ports`
/// on localhost: the ports servers the caller started are listening on, so
/// a command can reach a dev server without leaving the sandbox. Every other
/// loopback port stays closed, as it is in Codex and Claude Code unless their
/// `allow_local_binding` is turned on.
pub fn build_command_with_proxy_and_loopback(
    command: &str,
    project_root: &Path,
    policy: &SandboxPolicy,
    proxy_port: u16,
    allow_local_binding: bool,
    weaker_macos_isolation: bool,
    loopback_ports: &[u16],
) -> Result<Command> {
    build_command_inner(
        command,
        project_root,
        policy,
        Some((proxy_port, allow_local_binding, weaker_macos_isolation)),
        loopback_ports,
    )
}

fn build_command_inner(
    command: &str,
    project_root: &Path,
    policy: &SandboxPolicy,
    proxy: Option<(u16, bool, bool)>,
    loopback_ports: &[u16],
) -> Result<Command> {
    let canonical = project_root
        .canonicalize()
        .unwrap_or_else(|_| project_root.to_path_buf());
    let root = canonical.to_string_lossy();
    let home = std::env::var("HOME").unwrap_or_else(|_| "/Users".into());
    validate_seatbelt_path(&root)?;
    validate_seatbelt_path(&home)?;
    for config in crate::defaults::config_folders(&home) {
        validate_seatbelt_path(&config.to_string_lossy())?;
    }

    // Phase 4a of #934: cache the compiled SBPL by
    // (canonical_root, home, proxy, policy). The build closure runs
    // at most once per distinct key; on the warm path this is a
    // single HashMap::get + clone (sub-microsecond) instead of the
    // ~3-6 ms canonicalize + format!s + concatenations dance below.
    //
    // The .clone() of `policy` and `home` here is the cost of having
    // an owned cache key. It's a few hundred bytes for the worst
    // realistic policy and runs once per cache miss — negligible
    // next to the build cost it amortizes.
    let tmpdir = resolve_tmpdir(&home);
    // Only the proxied profile restricts loopback; the open one allows it all.
    let mut loopback_ports = if proxy.is_some() {
        loopback_ports.to_vec()
    } else {
        Vec::new()
    };
    loopback_ports.sort_unstable();
    loopback_ports.dedup();
    let configs = crate::protected_folders::linked_configs(&home);
    let mut protected = protected_folders(&canonical, policy);
    let mut passed = passed_folders(&canonical, policy);
    for linked in &configs {
        protected.extend(linked.closed.iter().cloned());
        passed.extend(linked.passed.iter().cloned());
        // Koda's folder stays where it is.
        passed.extend(
            linked
                .folder
                .iter()
                .filter_map(|f| f.parent())
                .map(Path::to_path_buf),
        );
    }
    let key = crate::seatbelt_cache::ProfileKey {
        canonical_root: canonical.clone(),
        home: home.clone(),
        config_folders: crate::defaults::config_folders(&home),
        tmpdir,
        protected,
        passed,
        proxy,
        loopback_ports,
        policy: policy.clone(),
    };

    // Pre-compute the policy-overlay rules OUTSIDE the cache closure
    // because policy_overlay_rules returns Result and the cache API
    // takes an infallible closure. Validation is cheap (path char
    // checks) and idempotent, so doing it on every call is fine even
    // when the cache hits.
    let overlay = policy_overlay_rules(policy)?;

    let mut profile = crate::seatbelt_cache::get_or_compute(key, |k| {
        let root = k.canonical_root.to_string_lossy();
        let home = &k.home;
        // Start from the project profile then append credential deny
        // rules. Seatbelt evaluates rules in order; later rules win
        // for the same path, so the denies override the earlier broad
        // `(allow file-read*)`. Same last-match-wins approach as
        // Gemini CLI's seatbeltArgsBuilder.ts.
        let mut profile = match k.proxy {
            _ if k.policy.net.offline => build_profile_string_with_network(
                &root,
                &network_offline_rules(k.policy.net.allow_local_binding),
            ),
            Some((port, allow_local_binding, weaker_macos_isolation)) => {
                build_proxied_profile_string_with_loopback(
                    &root,
                    port,
                    allow_local_binding,
                    weaker_macos_isolation,
                    &k.loopback_ports,
                )
            }
            None => build_profile_string(&root),
        };
        // Before the denies below, so project-subdir and credential denies
        // still win over it (last-match-wins).
        if let Some(tmpdir) = &k.tmpdir {
            profile.push_str(&tmpdir_allow_rules(tmpdir));
        }
        profile.push_str(&credential_deny_rules(home));
        // Gap 1 of #1072: enforce git hook + config write restrictions
        // when allow_git_config is false (the default). Emitted after
        // credential denies and before the caller-supplied policy overlay
        // so any future explicit allow_read_within_deny entries for git
        // paths still win. The flag is part of the cache key, so misses
        // are safe and hits are correct.
        if !k.policy.fs.allow_git_config {
            profile.push_str(&git_config_deny_rules(&root));
        }
        profile.push_str(&overlay);
        // After the policy, which opens the whole project in Auto.
        profile.push_str(&protected_subdir_deny_rules(&k.protected));
        // Last of the cached rules, so no allow above reopens them.
        profile.push_str(&protected_ancestor_rules(
            &k.canonical_root,
            k.tmpdir.as_deref(),
            &k.policy,
            &k.protected,
            &k.passed,
        ));
        profile
    });
    // Outside the cache, since what they look up may change at any time, and
    // after every rule that opens a folder.
    profile.push_str(&crate::nested_git::seatbelt_rules(
        policy,
        &canonical,
        Path::new(&home),
    ));
    profile.push_str(&home_rules(policy, &canonical, &home));
    profile.push_str(&linked_folder_rules(&configs, &canonical));
    profile.push_str(&secret_deny_rules(&home));
    // Outside the cache: a socket may be protected at any time.
    profile.push_str(&server_socket_rules(&home)?);
    profile.push_str(&closed_folder_rules(&policy.fs));
    // A closed path may be a link to a device, or lead through one.
    profile.push_str(DEVICE_RULES);
    Ok(shell_under(profile, command, project_root))
}

/// `command` in a shell that `profile` holds, in the folder `cwd`.
fn shell_under(profile: String, command: &str, cwd: &Path) -> Command {
    let mut cmd = Command::new(SANDBOX_EXEC);
    cmd.arg("-p")
        .arg(profile)
        .arg("sh")
        .arg("-c")
        .arg(command)
        .current_dir(cwd);
    // #1228: scrub the LLM-bound shell's env down to the allowlist.
    // Seatbelt's SBPL profile gates filesystem access but does NOT touch
    // env vars — without this call, a prompt-injected `env | grep KEY`
    // exfiltrates OPENAI_API_KEY etc. straight into the LLM transcript.
    crate::env::scrub(&mut cmd, command);
    cmd
}

/// `command` as the user let it out of the sandbox, held to what `policy`
/// closes ([`crate::outside`]): it may write everywhere else, reach every
/// host and signal every process.
///
/// It asks no other program to act for it, which would run outside these
/// rules and read a closed folder for it: the Mach services are the list
/// every command has, so no Apple events, `launchctl` or `open`, and the Unix
/// sockets those of the user's keys and of names. Docker's isn't among them.
/// Codex's approved commands keep its list of services as well.
pub fn build_outside(
    command: &str,
    project_root: &Path,
    policy: &SandboxPolicy,
) -> Result<Command> {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/Users".into());
    validate_seatbelt_path(&home)?;
    let mut profile = build_profile_string_with_network("/private/tmp", &network_open_rules());
    profile.push_str("(allow file-write*)\n(allow signal)\n");
    // Terminals of its own, which a test suite needs.
    profile.push_str(
        "(allow pseudo-tty)\n\
         (allow file-read* file-read-data file-ioctl (literal \"/dev/ptmx\"))\n\
         (allow file-read* file-read-data file-ioctl (require-all \
         (regex #\"^/dev/ttys[0-9]+$\") (extension \"com.apple.sandbox.pty\")))\n",
    );
    profile.push_str(&trustd_mach_lookup_rules());
    // By its path, so nothing else takes its place: another program's socket,
    // moved there, would be reached. That's also why none in the project is open.
    // The agent loads a key provider only from these folders.
    if let Some(socket) = crate::outside::ssh_agent() {
        let at = quoted(&socket.to_string_lossy());
        profile.push_str(&format!(
            "(allow network-outbound (remote unix-socket (path-literal \"{at}\")))\n\
             (deny file-write* (literal \"{at}\") (regex #\"^/usr/local/lib\"))\n"
        ));
        for folder in socket.ancestors().skip(1) {
            let folder = quoted(&folder.to_string_lossy());
            profile.push_str(&format!(
                "(deny file-write-unlink (literal \"{folder}\"))\n"
            ));
        }
    }
    profile.push_str(&koda_settings_rules(&home));
    let configs = crate::protected_folders::linked_configs(&home);
    for path in configs.iter().flat_map(|linked| &linked.closed) {
        let path = quoted(&path.to_string_lossy());
        profile.push_str(&format!("(deny file-write* (subpath \"{path}\"))\n"));
    }
    profile.push_str(&secret_deny_rules(&home));
    profile.push_str(&server_socket_rules(&home)?);
    profile.push_str(&closed_folder_rules(&policy.fs));
    profile.push_str(DEVICE_RULES);
    Ok(shell_under(profile, command, project_root))
}

/// Whether a command can run in a sandbox here. Cached.
///
/// macOS allows no sandbox within a sandbox: where Koda itself runs in one, each
/// command ended with "sandbox_apply: Operation not permitted". So this runs
/// `true` in one that denies something, as one with the outer sandbox's own rules
/// is let through. Any other failure of the try, as on a machine that can start no
/// process just now, says nothing about the sandbox.
pub fn is_available() -> bool {
    use std::sync::OnceLock;
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let tried = std::process::Command::new(SANDBOX_EXEC)
            .args(["-p", PROBE, "/usr/bin/true"])
            .stdin(std::process::Stdio::null())
            .output();
        match tried {
            Ok(output) => !refuses_a_sandbox(&String::from_utf8_lossy(&output.stderr)),
            // Not there, or an outer sandbox doesn't let it start.
            Err(error) => !matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
            ),
        }
    })
}

const PROBE: &str = "(version 1)(allow default)(deny file-write* (literal \"/\"))";

fn refuses_a_sandbox(stderr: &str) -> bool {
    stderr.contains("sandbox_apply")
}

/// Reject paths containing characters that could end the quoted string a path
/// is in. A crafted `project_root` with a `"` could inject arbitrary seatbelt
/// rules into the profile, completely defeating the sandbox. A bracket inside
/// the quotes is only a character, as in a folder named `app (1)`.
///
/// We reject rather than escape because legitimate filesystem paths should
/// never contain these characters, and escaping adds subtle semantic risk.
pub(crate) fn validate_seatbelt_path(s: &str) -> Result<()> {
    const FORBIDDEN: &[char] = &['"', '\\', '\0'];
    if let Some(c) = s.chars().find(|c| FORBIDDEN.contains(c)) {
        anyhow::bail!("Path contains character {c:?} unsafe for seatbelt profile: {s:?}");
    }
    Ok(())
}

/// The process temp directory the sandboxed command should be able to write.
///
/// macOS's `TMPDIR` is per-user, under `/private/var/folders/xx/…/T/`, not
/// `/tmp`. clang, `cc`-driven build scripts (`aws-lc-sys`), `mktemp` and
/// many other tools write there, and `env::scrub` already passes `TMPDIR`
/// through to the child. Codex does the same: its writable roots are the
/// workspace, `/tmp` and `$TMPDIR`.
///
/// Returns the canonical path (seatbelt matches the kernel's view, where
/// `/var` is `/private/var`) or `None` when unset, relative, missing, not a
/// directory, unsafe in profile syntax, or equal to `$HOME` or one of its
/// ancestors (`TMPDIR=/` must not make the whole filesystem writable).
fn resolve_tmpdir(home: &str) -> Option<String> {
    resolve_tmpdir_from(std::env::var_os("TMPDIR"), home)
}

fn resolve_tmpdir_from(raw: Option<std::ffi::OsString>, home: &str) -> Option<String> {
    let raw = raw?;
    let path = Path::new(&raw);
    if !path.is_absolute() {
        return None;
    }
    let canonical = path.canonicalize().ok().filter(|p| p.is_dir())?;
    if Path::new(home)
        .canonicalize()
        .is_ok_and(|h| h.starts_with(&canonical))
    {
        return None;
    }
    let s = canonical.to_string_lossy().into_owned();
    validate_seatbelt_path(&s).ok()?;
    Some(s)
}

/// Allow writes to the per-user temp directory.
///
/// Safe to widen the baseline this far: the directory is private to the
/// user (mode 0700 under `/var/folders`), the same trust level as the
/// `/tmp` grant next to it, and it holds no credentials or project files.
/// Emitted before the credential and protected-subdir denies, so those
/// still override it.
pub(crate) fn tmpdir_allow_rules(tmpdir: &str) -> String {
    format!(
        "; ── per-user temp dir ($TMPDIR; clang and build scripts write here) ──\n\
         (allow file-write* (subpath \"{tmpdir}\"))\n"
    )
}

/// `path` as it stands between the quotes of a rule. For a path that a link led
/// to, whose name may be anything: [`validate_seatbelt_path`] has seen only the
/// link's own, and a rule left out for it would leave the folder open.
fn quoted(path: &str) -> String {
    path.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Canonicalize `{home}/{rel}` if the path exists; otherwise return raw path.
/// This ensures seatbelt subpath/literal rules match the kernel's view of the
/// path (e.g. `/var` → `/private/var` on macOS).
pub(crate) fn home_path(home: &str, rel: &str) -> String {
    let p = Path::new(home).join(rel);
    p.canonicalize().unwrap_or(p).to_string_lossy().into_owned()
}

/// Build the seatbelt profile for the project-mode baseline.
///
/// Strategy: deny-by-default (allowlist), then open reads everywhere and
/// restrict writes to project + temp + cache dirs. Network policy is
/// pluggable via `network_rules` so the same baseline serves both the
/// open-network mode (legacy) and the proxied mode (Phase 3a).
///
/// A command may signal what runs in its own sandbox, as in Codex's
/// `seatbelt_base_policy.sbpl`: `server & …; kill $!` and `timeout` need it.
/// Each `sandbox-exec` run is a sandbox of its own, so that reaches neither
/// the user's processes nor another command's.
///
/// Use [`network_open_rules`] for the legacy behavior or
/// [`network_proxied_rules`] for deny-by-default + single-port hole.
pub(crate) fn build_profile_string_with_network(root: &str, network_rules: &str) -> String {
    format!(
        "(version 1)\n\
         (deny default)\n\
         (allow file-read*)\n\
         {NO_TERMINAL_RULE}\
         (allow file-write*\n\
           (subpath \"{root}\")\n\
           (subpath \"/private/tmp\")\n\
           (subpath \"/tmp\"))\n\
         {DEVICE_RULES}\
         {network_rules}\
         (allow process-exec*)\n\
         (allow process-fork)\n\
         (allow signal (target same-sandbox))\n\
         (allow sysctl-read)\n\
         (allow ipc-posix*)\n\
         {MACH_BASE_RULES}\
         {MACH_DENY_XPC_RULE}"
    )
}

/// The devices that every command may write, as `>/dev/null` does. They hold
/// nothing to protect.
const DEVICE_RULES: &str = "(allow file-write*\n\
       (literal \"/dev/null\")\n\
       (literal \"/dev/stderr\")\n\
       (literal \"/dev/stdout\")\n\
       (literal \"/dev/urandom\"))\n";

/// No terminal, the reads allowed before this included. A command started
/// with one gets it after this ([`terminal_rules`]). Serial ports
/// (`/dev/tty.usbserial-…`) aren't terminals and stay readable, and a
/// terminal's owner and times do too, for `ls -l /dev`.
const NO_TERMINAL_RULE: &str = "(deny file-read-data (regex #\"^/dev/tty([p-w][0-9a-f]+)?$\"))\n";

/// The Mach services every command may look up: Codex's base list
/// (`seatbelt_base_policy.sbpl`), and its preferences list
/// (`seatbelt_preferences_policy.sbpl`), which Codex adds when reads are
/// unrestricted, as Koda's are. Anything else, such as the pasteboard
/// (`com.apple.pasteboard.1`) or the DNS resolver (`com.apple.dnssd.service`),
/// is refused, where `(allow mach*)` let a command reach every service on
/// the machine.
const MACH_BASE_RULES: &str = "\
; \u{2500}\u{2500} Mach services: a list, as Codex's \u{2500}\u{2500}
(allow mach-lookup
  (global-name \"com.apple.system.opendirectoryd.libinfo\")
  (global-name \"com.apple.PowerManagement.control\"))
(allow ipc-posix-shm-read* (ipc-posix-name-prefix \"apple.cfprefs.\"))
(allow mach-lookup
  (global-name \"com.apple.cfprefsd.daemon\")
  (global-name \"com.apple.cfprefsd.agent\")
  (local-name \"com.apple.cfprefsd.agent\"))
(allow user-preference-read)
";

/// Codex's last Mach rule: no XPC service by name, whatever an allow above
/// says.
const MACH_DENY_XPC_RULE: &str = "(deny mach-lookup (xpc-service-name-prefix \"\"))\n";

/// The Mach services a command with network access may look up as well,
/// for TLS certificates and network settings: Codex's network list
/// (`seatbelt_network_policy.sbpl`) and its TLS trust service. Not in an
/// offline profile, as Codex adds them only with network access. DNS lookups
/// aren't among them: behind the proxy a command resolves nothing itself.
const MACH_NETWORK_RULES: &str = "\
(allow mach-lookup
  (global-name \"com.apple.bsd.dirhelper\")
  (global-name \"com.apple.system.opendirectoryd.membership\")
  (global-name \"com.apple.SecurityServer\")
  (global-name \"com.apple.networkd\")
  (global-name \"com.apple.ocspd\")
  (global-name \"com.apple.trustd.agent\")
  (global-name \"com.apple.SystemConfiguration.DNSConfiguration\")
  (global-name \"com.apple.SystemConfiguration.configd\")
  (global-name \"com.apple.TrustEvaluationAgent\"))
";

/// Build the seatbelt profile for the project-mode baseline (open network).
///
/// Strategy: deny-by-default (allowlist), then open reads everywhere and
/// restrict writes to project + temp + cache dirs.  Network left
/// unrestricted so `curl` / `cargo fetch` / `npm install` work without
/// modification (Phase 3 adds the proxy-based egress filter).
pub(crate) fn build_profile_string(root: &str) -> String {
    build_profile_string_with_network(root, &network_open_rules())
}

/// Network rules for the unrestricted mode, used when the thread's proxy
/// didn't start: every address, and no Unix socket but the system's that
/// resolves names, as in the other modes ([`network_proxied_rules`] says why).
/// Codex's full-network profile allows them all, for a user who asked for it.
pub(crate) fn network_open_rules() -> String {
    format!(
        "(allow network*)\n\
         (deny network-outbound (remote unix-socket))\n\
         (deny network-bind (local unix-socket))\n\
         (allow network-outbound (remote unix-socket (path-literal \"/private/var/run/mDNSResponder\")))\n\
         {MACH_NETWORK_RULES}"
    )
}

/// Network rules for a policy that's [offline](crate::NetPolicy::offline):
/// the proxied rules with no proxy to reach, so no TCP leaves the machine,
/// and none of the network's Mach services.
pub fn network_offline_rules(allow_local_binding: bool) -> String {
    let mut rules = String::new();
    rules.push_str("(allow network-inbound (local ip \"localhost:*\"))\n");
    rules.push_str("(allow network-bind (local ip \"localhost:*\"))\n");
    if allow_local_binding {
        rules.push_str("(allow network-bind (local ip \"*:*\"))\n");
        rules.push_str("(allow network-inbound (local ip \"*:*\"))\n");
        rules.push_str("(allow network-outbound (remote ip \"localhost:*\"))\n");
    }
    rules
}

/// Network rules for the Phase 3a proxied mode.
///
/// Deny-by-default network with these holes:
///
/// - **Outbound TCP to `127.0.0.1:{proxy_port}`** — the single egress hop.
///   Every well-behaved HTTP client routed via [`crate::proxy::proxy_env_vars`]
///   reaches the proxy through this rule.
/// - **No Unix sockets.** A socket can lead out of the sandbox: Docker's or
///   OrbStack's runs a container with the home folder mounted, ssh-agent's
///   signs with the user's keys, mDNSResponder's resolves any name. Codex
///   and Anthropic's sandbox-runtime allow none unless configured; a
///   command that needs one asks to leave the sandbox.
/// - **Inbound on `localhost:*`** — debugger attach, Node `--inspect`, etc.
///   Localhost-only, no security implication.
/// - **Bind on `localhost:*`** — always allowed for the same reason.
/// - **Any local port, both ways** — only when `allow_local_binding` is
///   true (`[sandbox] allow_local_binding`), with the rules Codex and Claude
///   Code's sandbox-runtime use for the same setting: bind and inbound on
///   `*:*`, since a dual-stack socket bound to 127.0.0.1 is
///   `::ffff:127.0.0.1`, which `localhost` doesn't match; outbound only to
///   `localhost`, so nothing else leaves except through the proxy. That lets
///   a test start a server and connect to it.
///
/// - **The network's Mach services** (`MACH_NETWORK_RULES`): certificate
///   checks and network settings, as Codex's network list. The per-user
///   `trustd.agent` is among them, as in Codex, so `gh` and other Go
///   programs validate certificates.
///
/// When `weaker_macos_isolation` is true (Phase 3e of #934) we additionally
/// permit the system `trustd` daemon, as Claude Code's
/// `enableWeakerNetworkIsolation` does. trustd learns the hostnames you're
/// validating against (a metadata leak), but it has no power to widen the
/// network egress surface, which the kernel SBPL still enforces
/// independently.
///
/// Pattern mirrors Gemini CLI's `sandbox-macos-strict-proxied.sb`.
pub fn network_proxied_rules(
    proxy_port: u16,
    allow_local_binding: bool,
    weaker_macos_isolation: bool,
) -> String {
    let mut rules = String::new();
    // SBPL gotcha: `(remote tcp "<host>:<port>")` only accepts `*` or
    // `localhost` as the host — a literal `127.0.0.1` causes
    // sandbox-exec to reject the entire profile with
    // "host must be * or localhost in network address". `localhost`
    // covers both 127.0.0.1 and ::1 via the kernel resolver, so a
    // single rule is correct AND complete. Discovered the hard way
    // when wiring 3c kernel-enforcement to the koda-core test that
    // actually invokes sandbox-exec (the unit tests in 3b only
    // grepped the profile string and never asked the kernel to parse
    // it). See koda-core/src/sandbox.rs::tests::build_attaches_*.
    rules.push_str(&format!(
        "(allow network-outbound (remote tcp \"localhost:{proxy_port}\"))\n"
    ));
    rules.push_str("(allow network-inbound (local ip \"localhost:*\"))\n");
    rules.push_str("(allow network-bind (local ip \"localhost:*\"))\n");
    if allow_local_binding {
        rules.push_str("(allow network-bind (local ip \"*:*\"))\n");
        rules.push_str("(allow network-inbound (local ip \"*:*\"))\n");
        rules.push_str("(allow network-outbound (remote ip \"localhost:*\"))\n");
    }
    rules.push_str(MACH_NETWORK_RULES);
    if weaker_macos_isolation {
        rules.push_str(&trustd_mach_lookup_rules());
    }
    rules
}

/// SBPL rules permitting mach-lookups to Apple's `trustd` family.
///
/// These two services are the entire reason the `weaker_macos_isolation`
/// flag exists. Kept as a separate fn so the snapshot tests can
/// substring-match against the exact wire form without re-deriving it.
///
/// Why both names: Apple split `trustd` into `trustd` (system) and
/// `trustd.agent` (per-user) somewhere around macOS 11; depending on
/// what the calling binary links against and which user it runs as,
/// either may be the actual lookup target. Permitting both is the only
/// way to handle every binary in one rule set.
fn trustd_mach_lookup_rules() -> String {
    let mut rules = String::from(
        "; \u{2500}\u{2500} weaker_macos_isolation: Apple trustd for Go-style out-of-process TLS \u{2500}\u{2500}\n",
    );
    rules.push_str("(allow mach-lookup (global-name \"com.apple.trustd\"))\n");
    rules.push_str("(allow mach-lookup (global-name \"com.apple.trustd.agent\"))\n");
    rules
}

/// Build the seatbelt profile for the proxied egress mode (Phase 3a).
///
/// Same baseline as the open-network profile but with [`network_proxied_rules`]
/// in place of the open-network allow.
pub fn build_proxied_profile_string(
    root: &str,
    proxy_port: u16,
    allow_local_binding: bool,
    weaker_macos_isolation: bool,
) -> String {
    build_proxied_profile_string_with_loopback(
        root,
        proxy_port,
        allow_local_binding,
        weaker_macos_isolation,
        &[],
    )
}

/// [`build_proxied_profile_string`] with [`loopback_port_rules`] added.
pub fn build_proxied_profile_string_with_loopback(
    root: &str,
    proxy_port: u16,
    allow_local_binding: bool,
    weaker_macos_isolation: bool,
    loopback_ports: &[u16],
) -> String {
    let mut net = network_proxied_rules(proxy_port, allow_local_binding, weaker_macos_isolation);
    net.push_str(&loopback_port_rules(loopback_ports));
    build_profile_string_with_network(root, &net)
}

/// Outbound TCP to each of `ports` on localhost (127.0.0.1 and ::1). The
/// host must be spelled `localhost`; see [`network_proxied_rules`].
pub fn loopback_port_rules(ports: &[u16]) -> String {
    ports
        .iter()
        .map(|port| format!("(allow network-outbound (remote tcp \"localhost:{port}\"))\n"))
        .collect()
}

/// What the policy opens beside the project at `root`: a sub-agent's parent
/// project, say.
fn opened_beside<'a>(root: &'a Path, policy: &'a SandboxPolicy) -> impl Iterator<Item = &'a Path> {
    let opened = policy.fs.allow_write.iter().map(|p| p.as_path());
    opened.filter(move |opened| *opened != root)
}

/// The project's agents and skills and where they lead, and where links to those
/// of the other folders a command may write do.
fn protected_folders(root: &Path, policy: &SandboxPolicy) -> Vec<PathBuf> {
    let mut paths = crate::protected_folders::protected_paths(root);
    paths.extend(opened_beside(root, policy).flat_map(crate::protected_folders::linked_paths));
    paths
}

/// The folders that those links are in or lead through.
fn passed_folders(root: &Path, policy: &SandboxPolicy) -> Vec<PathBuf> {
    std::iter::once(root)
        .chain(opened_beside(root, policy))
        .flat_map(crate::protected_folders::passed_folders)
        .collect()
}

/// Generate seatbelt deny-write rules for protected project subdirectories.
///
/// Prevents sandboxed commands from modifying agent definitions or skills
/// that could alter system prompts or tool access on next thread.  Same
/// pattern as Claude Code blocking writes to `.claude/settings.json` and
/// `.claude/agents/`.
pub(crate) fn protected_subdir_deny_rules(protected: &[PathBuf]) -> String {
    let mut rules = String::from(
        "; ── deny writes to protected project subdirs (.koda/agents, .koda/skills) ──\n",
    );
    for path in protected {
        let path = quoted(&path.to_string_lossy());
        rules.push_str(&format!("(deny file-write* (subpath \"{path}\"))\n"));
    }
    rules
}

/// Generate seatbelt deny rules for credential paths.
///
/// Two tiers:
/// - **Write-only deny** for most paths — lets CLI tools read their own
///   credentials while preventing sandboxed commands from modifying them.
/// - **Full read+write deny** for `koda/db` only — koda's own API keys
///   should never be accessible from inside the sandbox (#847).
///
/// Rules are placed *after* the broad `(allow file-read*)` so that
/// seatbelt's last-match-wins semantics make them take precedence.
pub(crate) fn credential_deny_rules(home: &str) -> String {
    let mut rules = String::from("; ── strict: write-protect credential dirs (reads allowed) ──\n");

    // Tier 1 — write-only deny (CLI tools can still read).
    let in_config = CREDENTIAL_CONFIG_SUBDIRS
        .iter()
        .map(|rel| format!(".config/{rel}"));
    let folders = CREDENTIAL_SUBDIRS.iter().map(|rel| rel.to_string());
    for rel in folders.chain(in_config) {
        let p = quoted(&home_path(home, &rel));
        rules.push_str(&format!("(deny file-write* (subpath \"{p}\"))\n"));
    }
    for rel in CREDENTIAL_FILES {
        let p = quoted(&home_path(home, rel));
        rules.push_str(&format!("(deny file-write* (literal \"{p}\"))\n"));
    }

    rules.push_str(&koda_settings_rules(home));
    rules.push_str(&secret_deny_rules(home));
    rules
}

/// Keep commands from changing Koda's own settings, which decide what the next
/// thread runs.
fn koda_settings_rules(home: &str) -> String {
    let mut rules = String::new();
    for config in crate::defaults::config_folders(home) {
        let koda = home_path(
            &config.to_string_lossy(),
            crate::defaults::KODA_CONFIG_SUBDIR,
        );
        // Its worktrees apart: a thread there writes its own checkout.
        let worktrees = home_path(&koda, crate::defaults::KODA_WORKTREES_SUBDIR);
        let (koda, worktrees) = (quoted(&koda), quoted(&worktrees));
        rules.push_str(&format!(
            "(deny file-write* (require-all (subpath \"{koda}\") \
             (require-not (subpath \"{worktrees}\"))))\n"
        ));
    }
    rules
}

/// Close Koda's own secrets, reads included. Also last in a profile, since a
/// thread on Koda's own folder opens that: a command could move them out of
/// these rules' reach.
fn secret_deny_rules(home: &str) -> String {
    let mut rules = String::from(
        "; \u{2500}\u{2500} strict: full deny for koda-internal secrets \u{2500}\u{2500}\n",
    );
    let mut above = std::collections::BTreeSet::new();
    for config in crate::defaults::config_folders(home) {
        for rel in CREDENTIAL_CONFIG_FULL_DENY {
            let path = home_path(&config.to_string_lossy(), rel);
            above.extend(Path::new(&path).ancestors().skip(1).map(Path::to_path_buf));
            let p = quoted(&path);
            rules.push_str(&format!(
                "(deny file-read* file-write* (subpath \"{p}\"))\n"
            ));
        }
    }
    for folder in above {
        let p = quoted(&folder.to_string_lossy());
        rules.push_str(&format!("(deny file-clone (literal \"{p}\"))\n"));
    }
    rules
}

/// Close the credentials and Koda's settings that the policy's writable folders
/// hold, which those have just opened: a thread on the home folder could
/// write `~/.ssh` and Koda's `config.toml`. One that is a link can't be
/// replaced either, nor a folder above one moved away.
fn home_rules(policy: &SandboxPolicy, project_root: &Path, home: &str) -> String {
    let mut rules = String::from(
        "; \u{2500}\u{2500} credentials inside the writable folders \u{2500}\u{2500}\n",
    );
    let named = |path: &Path| {
        let path = path.to_string_lossy().into_owned();
        validate_seatbelt_path(&path).is_ok().then_some(path)
    };
    let allowed = policy.fs.allow_write.iter().map(|root| root.as_path());
    for root in std::iter::once(project_root).chain(allowed) {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let mut held = std::collections::BTreeSet::new();
        let mut hold = |path: &Path| {
            let above = path.ancestors().skip(1);
            let inside = above.take_while(|f| f.starts_with(&root) && *f != root);
            held.extend(inside.map(Path::to_path_buf));
        };
        for closed in crate::defaults::credentials_below(home, &root) {
            for path in [&closed.place, &closed.real] {
                hold(path);
                if let Some(p) = named(path) {
                    rules.push_str(&format!("(deny file-write* (subpath \"{p}\"))\n"));
                }
            }
        }
        for (koda, config) in crate::defaults::koda_folders_below(home, &root) {
            // Its worktrees apart: a thread there writes its own checkout.
            let worktrees = crate::defaults::KODA_WORKTREES_SUBDIR;
            for path in [&koda.place, &koda.real] {
                hold(path);
                if let Some(p) = named(path) {
                    rules.push_str(&format!(
                        "(deny file-write* (require-all (subpath \"{p}\") \
                         (require-not (subpath \"{p}/{worktrees}\"))))\n"
                    ));
                }
            }
            hold(&config.real);
            if let Some(p) = named(&config.real) {
                rules.push_str(&format!("(deny file-write* (literal \"{p}\"))\n"));
            }
        }
        for folder in held.iter().filter_map(|folder| named(folder)) {
            rules.push_str(&format!(
                "(deny file-write-unlink (literal \"{folder}\"))\n"
            ));
        }
    }
    rules
}

/// Close Koda's folder where a link leads to it, unless the thread works in it:
/// there it is the project. The links and `config.toml` are closed with the
/// protected folders in any case.
fn linked_folder_rules(configs: &[crate::protected_folders::LinkedConfig], root: &Path) -> String {
    let mut rules = String::new();
    for folder in configs.iter().filter_map(|linked| linked.folder.as_ref()) {
        let worktrees = folder.join(crate::defaults::KODA_WORKTREES_SUBDIR);
        if root.starts_with(folder) && !root.starts_with(&worktrees) {
            continue;
        }
        let (koda, worktrees) = (
            quoted(&folder.to_string_lossy()),
            quoted(&worktrees.to_string_lossy()),
        );
        rules.push_str(&format!(
            "(deny file-write* (require-all (subpath \"{koda}\") \
             (require-not (subpath \"{worktrees}\"))))\n"
        ));
    }
    rules
}

/// Close Koda's shared server and the user's `screen` and `tmux` sessions to
/// the command ([`crate::server_socket`]), as Codex's `seatbelt_daemon.rs`
/// closes its daemon: they can't be read, written or connected to, and no
/// folder above them can be renamed, which would move them past rules that
/// name paths. That they are there may be read, or `ls -l /tmp` would fail.
/// Emitted last, so nothing reopens them.
fn server_socket_rules(home: &str) -> Result<String> {
    let mut rules = String::from("; \u{2500}\u{2500} Koda's shared server \u{2500}\u{2500}\n");
    let mut above = std::collections::BTreeSet::new();
    let mut closed = crate::server_socket::folders(home);
    closed.extend(crate::server_socket::sockets());
    for path in &closed {
        validate_seatbelt_path(&path.to_string_lossy())?;
    }
    // One the profile can't name is no reason to run nothing.
    let sessions = crate::server_socket::sessions(home).into_iter();
    closed.extend(sessions.filter(|path| validate_seatbelt_path(&path.to_string_lossy()).is_ok()));
    for path in closed {
        let p = path.to_string_lossy();
        rules.push_str(&format!(
            "(deny file-read* file-write* (literal \"{p}\") (subpath \"{p}\"))\n\
             (allow file-read-metadata (literal \"{p}\"))\n\
             (deny network-outbound (remote unix-socket (subpath \"{p}\")))\n"
        ));
        above.extend(path.ancestors().skip(1).map(Path::to_path_buf));
    }
    for folder in above {
        let p = folder.to_string_lossy();
        rules.push_str(&format!(
            "(deny file-write-unlink (require-all (vnode-type DIRECTORY) (literal \"{p}\")))\n"
        ));
    }
    Ok(rules)
}

/// Deny writes to `.git/config` and `.git/hooks/` when
/// `policy.fs.allow_git_config` is `false` (the default).
///
/// These two paths are the primary vectors for git-based sandbox escape:
///
/// - `.git/config` — `git config core.fsmonitor <cmd>` or
///   `core.hookspath` register arbitrary executables that run on the
///   next porcelain command.  Preventing writes here blocks the
///   registration step.
/// - `.git/hooks/` — direct creation / replacement of hook scripts
///   (`post-checkout`, `pre-commit`, etc.) achieves the same outcome
///   without touching `config`.
///
/// Seatbelt's last-match-wins semantics let this deny override the
/// broad `(allow file-write* (subpath "{root}"))` emitted earlier.
/// Called only when git config writes are restricted — the flag is
/// part of the seatbelt-cache key, so profiles diverge correctly.
///
/// Injection safety: `root` was already validated by
/// [`validate_seatbelt_path`] at the call site; appending well-known
/// ASCII subpaths (`.git/hooks`, `.git/config`) introduces no new
/// S-expression metacharacters.
pub(crate) fn git_config_deny_rules(root: &str) -> String {
    let mut rules = String::from(
        "; ── deny git hook+config writes (allow_git_config = false, #1072 Gap 1) ──\n",
    );
    // Deny ALL writes inside .git/hooks — prevents direct hook placement.
    rules.push_str(&format!(
        "(deny file-write* (subpath \"{root}/.git/hooks\"))\n"
    ));
    // Deny writes to .git/config — blocks `git config core.fsmonitor …`.
    rules.push_str(&format!(
        "(deny file-write* (literal \"{root}/.git/config\"))\n"
    ));
    rules
}

/// Deny removing or renaming every writable root, and each folder between a
/// writable root and a protected path inside it: Codex's `root_anchor_denies`
/// for the roots and its protected ancestors of read-only paths for the
/// folders.
///
/// The deny rules name paths, so `mv .git moved`, a write to
/// `moved/hooks/pre-commit` and `mv moved .git` would plant a hook; so would
/// moving `.git` aside and making a new one. The same goes for a whole root:
/// the notes vault sits inside its own writable subpath, so `mv vault /tmp/n`,
/// a hook written to `/tmp/n/.git/hooks` and `mv /tmp/n vault` would get past
/// the deny on `vault/.git`. A rename unlinks the folder from its old name,
/// which `file-write-unlink` on the directory refuses. The files and folders
/// in the roots are unaffected.
///
/// The writable roots are the project, the temp folders and the policy's
/// `allow_write`; the protected paths are `.koda/agents`, `.koda/skills` and
/// what they lead to, the git paths and the policy's
/// `deny_write_within_allow`. The folders in `passed` stay in place, too.
pub(crate) fn protected_ancestor_rules(
    root: &Path,
    tmpdir: Option<&str>,
    policy: &SandboxPolicy,
    protected_folders: &[PathBuf],
    passed: &[PathBuf],
) -> String {
    let mut writable: Vec<PathBuf> = vec![root.to_path_buf(), PathBuf::from("/private/tmp")];
    writable.extend(tmpdir.map(PathBuf::from));
    writable.extend(
        policy
            .fs
            .allow_write
            .iter()
            .map(|p| p.as_path().to_path_buf()),
    );

    let mut protected = protected_folders.to_vec();
    if !policy.fs.allow_git_config {
        protected.extend([root.join(".git/hooks"), root.join(".git/config")]);
    }
    protected.extend(
        policy
            .fs
            .deny_write_within_allow
            .iter()
            .map(|p| p.as_path().to_path_buf()),
    );
    let holding: Vec<&Path> = protected
        .iter()
        .filter_map(|path| path.parent())
        .chain(passed.iter().map(PathBuf::as_path))
        .collect();
    let mut ancestors = std::collections::BTreeSet::new();
    for writable_root in &writable {
        ancestors.insert(writable_root.clone());
        for folder in &holding {
            let inside = |above: &&Path| above.starts_with(writable_root);
            ancestors.extend(folder.ancestors().take_while(inside).map(Path::to_path_buf));
        }
    }
    let mut rules = String::from(
        "; \u{2500}\u{2500} no moving a writable root or a folder above a protected path \u{2500}\u{2500}\n",
    );
    for folder in ancestors {
        let p = quoted(&folder.to_string_lossy());
        rules.push_str(&format!(
            "(deny file-write-unlink (require-all (vnode-type DIRECTORY) (literal \"{p}\")))\n"
        ));
        // Nor shut, where a link is in it or below it: Koda couldn't see it for
        // the next command. A writable root can be; then it is closed whole.
        if !writable.contains(&folder) && passed.iter().any(|p| p.starts_with(&folder)) {
            rules.push_str(&format!(
                "(deny file-write-mode file-write-acl (literal \"{p}\"))\n"
            ));
        }
    }
    rules
}

/// Phase 1b of #934: render `policy.fs.*` into seatbelt rules.
///
/// Layered to match the issue's two-rule semantics. Order matters in
/// seatbelt (last match wins), so within each layer we emit denies
/// *before* their carve-out allows:
///
///   1. `allow_write`               — widen the writable set.
///   2. `deny_write_within_allow`   — protect spots inside the writes.
///
/// `deny_read` and `allow_read_within_deny` come after everything else
/// ([`closed_folder_rules`]).
///
/// Each path is validated through [`validate_seatbelt_path`], or escaped, to prevent
/// S-expression injection — `allow_write: vec!["foo\")(allow file-write*"]`
/// would otherwise let a caller punch through their own sandbox.
///
/// Returns the empty string for an all-default policy, which keeps the
/// pre-#934 byte-identical behavior promised by [`build_command`].
pub(crate) fn policy_overlay_rules(policy: &SandboxPolicy) -> Result<String> {
    let fs = &policy.fs;
    if fs.allow_write.is_empty() && fs.deny_write_within_allow.is_empty() && fs.terminal.is_none() {
        return Ok(String::new());
    }

    let mut rules =
        String::from("; \u{2500}\u{2500} policy overlay (Phase 1b of #934) \u{2500}\u{2500}\n");

    for p in &fs.allow_write {
        let s = p.as_path().to_string_lossy();
        validate_seatbelt_path(&s)?;
        rules.push_str(&format!("(allow file-write* (subpath \"{s}\"))\n"));
    }
    for p in &fs.deny_write_within_allow {
        let s = p.as_path().to_string_lossy();
        // Escaped, since a link in the project may lead to any name.
        let s = quoted(&s);
        rules.push_str(&format!("(deny file-write* (subpath \"{s}\"))\n"));
    }
    if let Some(terminal) = &fs.terminal {
        rules.push_str(&terminal_rules(&terminal.to_string_lossy())?);
    }
    Ok(rules)
}

/// Close what the policy closes ([`crate::FsPolicy::deny_read`]), after every
/// rule that opens something.
///
/// - **Closed whole,** to reads and writes, but for what is open in it, which
///   the rules before go on deciding.
/// - **It stays where it is.** The rules name paths, so a command that moves a
///   folder above a closed one has it under a name that no rule has, and so
///   has the next command. Nor can such a folder be cloned, which copies all
///   that is in it and is judged by its own name alone, or shut (`chmod 000`):
///   Koda looks for repositories in it, whose `.git` it closes.
/// - **So does what is open in it,** and what decides what is closed
///   ([`crate::FsPolicy::held`]): a link in the place of an open folder would
///   open what it leads to.
/// - **That it is there may be read,** or `ls -l` of the folder it is in
///   would fail, and programs that look at each folder on the way to an open
///   one in it.
pub(crate) fn closed_folder_rules(fs: &crate::FsPolicy) -> String {
    let borders = fs.borders();
    if borders.is_empty() && fs.held.is_empty() {
        return String::new();
    }
    let mut rules = String::from("; \u{2500}\u{2500} closed folders \u{2500}\u{2500}\n");
    let mut above = std::collections::BTreeSet::new();
    for held in fs.held.iter().map(crate::PathPattern::as_path) {
        above.extend(held.ancestors().skip(1).map(Path::to_path_buf));
        let p = quoted(&held.to_string_lossy());
        rules.push_str(&format!("(deny file-write* (subpath \"{p}\"))\n"));
    }
    for (path, closed) in &borders {
        above.extend(path.ancestors().skip(1).map(Path::to_path_buf));
        if !closed {
            let p = quoted(&path.to_string_lossy());
            rules.push_str(&format!("(deny file-write-unlink (literal \"{p}\"))\n"));
            continue;
        }
        let open: String = borders
            .iter()
            .filter(|(inside, closed)| !closed && inside.starts_with(path))
            .map(|(inside, _)| {
                format!(
                    " (require-not (subpath \"{}\"))",
                    quoted(&inside.to_string_lossy())
                )
            })
            .collect();
        let p = quoted(&path.to_string_lossy());
        rules.push_str(&format!(
            "(deny file-read* file-write* (require-all (subpath \"{p}\"){open}))\n\
             (deny network-outbound (remote unix-socket (subpath \"{p}\")))\n\
             (allow file-read-metadata (literal \"{p}\"))\n"
        ));
    }
    for folder in above {
        let p = quoted(&folder.to_string_lossy());
        rules.push_str(&format!(
            "(deny file-write-unlink file-write-mode file-write-acl \
             (require-all (vnode-type DIRECTORY) (literal \"{p}\")))\n\
             (deny file-clone (literal \"{p}\"))\n\
             (allow file-read-metadata (literal \"{p}\"))\n"
        ));
    }
    rules
}

/// The command's own terminal (`device`, a `/dev/ttys…` path) and
/// `/dev/tty`, which is that terminal for a command that leads its session:
/// reads, writes and ioctls (terminal settings, window size).
/// `file-read-data` is named since [`NO_TERMINAL_RULE`] names it: `file-read*`
/// alone doesn't win over that.
fn terminal_rules(device: &str) -> Result<String> {
    validate_seatbelt_path(device)?;
    Ok(format!(
        "; \u{2500}\u{2500} the command's own terminal \u{2500}\u{2500}\n\
         (allow file-read* file-read-data file-write* file-ioctl (literal \"{device}\"))\n\
         (allow file-read* file-read-data file-write* file-ioctl (literal \"/dev/tty\"))\n"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Koda inside another sandbox has none of its own, and its commands run as
    /// they are: each one ended with "sandbox_apply: Operation not permitted".
    #[test]
    fn there_is_no_sandbox_within_a_sandbox() {
        let case = std::process::Command::new(SANDBOX_EXEC)
            .args(["-p", "(version 1)(allow default)"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "seatbelt::tests::nested_case", "--ignored"])
            .output()
            .unwrap();
        assert!(case.status.success(), "{case:?}");
        assert!(is_available(), "and here there is one");
    }

    /// Not a test of its own: what Koda finds inside a sandbox.
    #[test]
    #[ignore = "run by the test above"]
    fn nested_case() {
        assert!(!is_available());
        assert!(!crate::is_available());
        let request = crate::SandboxTransformRequest {
            command: "echo hi",
            project_root: Path::new("/tmp"),
            policy: &SandboxPolicy::strict_default(),
            proxy_port: None,
            loopback: &crate::Loopback::default(),
        };
        let command = crate::current_runtime().transform(request).unwrap().command;
        assert_eq!(command.as_std().get_program(), "sh");
    }

    #[test]
    fn a_terminal_opens_just_that_device_and_dev_tty() {
        let mut policy = SandboxPolicy::strict_default();
        policy.fs.terminal = Some("/dev/ttys042".into());
        let overlay = policy_overlay_rules(&policy).unwrap();
        assert!(overlay.contains("(literal \"/dev/ttys042\")"));
        assert!(overlay.contains("(literal \"/dev/tty\")"));
        assert!(!overlay.contains("regex"), "no other terminal: {overlay}");
        assert_eq!(
            policy_overlay_rules(&SandboxPolicy::strict_default()).unwrap(),
            ""
        );
    }

    // ── Profile structure: deny rules present ──────────────────────────────

    #[test]
    fn strict_profile_write_protects_ssh_dir() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".into());
        let rules = credential_deny_rules(&home);
        let ssh = home_path(&home, ".ssh");
        assert!(
            rules.contains(&format!("(deny file-write* (subpath \"{ssh}\"))")),
            "strict profile must write-protect ~/.ssh"
        );
        // Reads should NOT be denied — CLI tools need credential access (#855).
        assert!(
            !rules.contains(&format!(
                "(deny file-read* file-write* (subpath \"{ssh}\"))"
            )),
            "strict profile must NOT read-deny ~/.ssh (breaks ssh/git)"
        );
    }

    #[test]
    fn strict_profile_write_protects_aws_dir() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".into());
        let rules = credential_deny_rules(&home);
        let aws = home_path(&home, ".aws");
        assert!(
            rules.contains(&format!("(deny file-write* (subpath \"{aws}\"))")),
            "strict profile must write-protect ~/.aws"
        );
        assert!(
            !rules.contains(&format!(
                "(deny file-read* file-write* (subpath \"{aws}\"))"
            )),
            "strict profile must NOT read-deny ~/.aws (breaks aws CLI)"
        );
    }

    #[test]
    fn strict_profile_write_protects_gh_dir() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".into());
        let rules = credential_deny_rules(&home);
        let gh = home_path(&home, ".config/gh");
        assert!(
            rules.contains(&format!("(deny file-write* (subpath \"{gh}\"))")),
            "strict profile must write-protect ~/.config/gh"
        );
        assert!(
            !rules.contains(&format!("(deny file-read* file-write* (subpath \"{gh}\"))")),
            "strict profile must NOT read-deny ~/.config/gh (breaks gh CLI, #855)"
        );
    }

    #[test]
    fn strict_profile_write_protects_claude_dir() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".into());
        let rules = credential_deny_rules(&home);
        let claude = home_path(&home, ".claude");
        assert!(
            rules.contains(&format!("(deny file-write* (subpath \"{claude}\"))")),
            "strict profile must write-protect ~/.claude"
        );
    }

    #[test]
    fn strict_profile_write_protects_android_dir() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".into());
        let rules = credential_deny_rules(&home);
        let android = home_path(&home, ".android");
        assert!(
            rules.contains(&format!("(deny file-write* (subpath \"{android}\"))")),
            "strict profile must write-protect ~/.android"
        );
    }

    #[test]
    fn strict_profile_write_protects_netlify_dir() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".into());
        let rules = credential_deny_rules(&home);
        let netlify = home_path(&home, ".config/netlify");
        assert!(
            rules.contains(&format!("(deny file-write* (subpath \"{netlify}\"))")),
            "strict profile must write-protect ~/.config/netlify"
        );
    }

    #[test]
    fn strict_profile_write_protects_vercel_dir() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".into());
        let rules = credential_deny_rules(&home);
        let vercel = home_path(&home, ".config/vercel");
        assert!(
            rules.contains(&format!("(deny file-write* (subpath \"{vercel}\"))")),
            "strict profile must write-protect ~/.config/vercel"
        );
    }

    #[test]
    fn strict_profile_fully_denies_koda_db() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".into());
        let rules = credential_deny_rules(&home);
        let koda_db = home_path(&home, ".config/koda/db");
        assert!(
            rules.contains(&format!(
                "(deny file-read* file-write* (subpath \"{koda_db}\"))"
            )),
            "strict profile must fully deny ~/.config/koda/db (plaintext API keys, #847)"
        );
    }

    #[test]
    fn strict_profile_write_protects_credential_files() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".into());
        let rules = credential_deny_rules(&home);
        let netrc = home_path(&home, ".netrc");
        assert!(
            rules.contains(&format!("(deny file-write* (literal \"{netrc}\"))")),
            "strict profile must write-protect ~/.netrc"
        );
        assert!(
            !rules.contains(&format!(
                "(deny file-read* file-write* (literal \"{netrc}\"))"
            )),
            "strict profile must NOT read-deny ~/.netrc (breaks curl/wget)"
        );
    }

    #[test]
    fn strict_deny_rules_come_after_broad_allow() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".into());
        let project = Path::new("/tmp/test-project");
        let root = project.to_string_lossy().into_owned();
        let profile = build_profile_string(&root);
        let deny_rules = credential_deny_rules(&home);
        // Simulate what build_command does: project profile then deny rules.
        let full = format!("{profile}{deny_rules}");
        let allow_pos = full.find("(allow file-read*)").unwrap();
        // Full deny (koda/db) must come after broad allow.
        let deny_pos = full.find("(deny file-read* file-write*").unwrap();
        assert!(
            deny_pos > allow_pos,
            "deny rules must appear after the broad allow (last-match-wins)"
        );
        // Write-only deny must also come after broad allow.
        let write_deny_pos = full.find("(deny file-write*").unwrap();
        assert!(
            write_deny_pos > allow_pos,
            "write-deny rules must appear after the broad allow"
        );
    }

    // ── Path validation ────────────────────────────────────────────────────

    #[test]
    fn validate_seatbelt_path_rejects_quote() {
        assert!(validate_seatbelt_path("/tmp/evil\"').rs").is_err());
    }

    #[test]
    fn a_bracket_in_a_path_ends_nothing() {
        assert!(validate_seatbelt_path("/tmp/app (1)").is_ok());
        assert!(validate_seatbelt_path("/tmp/a\\\")(allow default)").is_err());
    }

    #[test]
    fn validate_seatbelt_path_accepts_normal() {
        assert!(validate_seatbelt_path("/Users/me/Projects/koda").is_ok());
    }

    // ── Phase 1b of #934: policy overlay rendering ───────────────────────

    #[test]
    fn policy_overlay_rules_empty_for_default_policy() {
        // Phase 0/1a invariant: empty policy must produce empty overlay so
        // the existing baseline behavior stays byte-identical.
        let overlay = policy_overlay_rules(&SandboxPolicy::strict_default()).unwrap();
        assert_eq!(overlay, "", "default policy must add zero rules");
    }

    #[test]
    fn policy_overlay_rules_emit_allow_write_then_deny_within() {
        let mut policy = SandboxPolicy::strict_default();
        policy.fs.allow_write = vec!["/work".into()];
        policy.fs.deny_write_within_allow = vec!["/work/.git/config".into()];
        let overlay = policy_overlay_rules(&policy).unwrap();

        let allow_pos = overlay
            .find(r#"(allow file-write* (subpath "/work"))"#)
            .expect("allow rule expected");
        let deny_pos = overlay
            .find(r#"(deny file-write* (subpath "/work/.git/config"))"#)
            .expect("deny rule expected");
        assert!(
            allow_pos < deny_pos,
            "allow must come before deny-within: {overlay}"
        );
    }

    #[test]
    fn policy_overlay_rules_validates_paths_to_prevent_injection() {
        // Hostile policy with S-expression-injection attempt must error
        // before producing a profile string. Otherwise a caller could
        // punch through their own sandbox via crafted paths.
        let mut policy = SandboxPolicy::strict_default();
        policy.fs.allow_write = vec![r#"/foo")(allow file-write*"#.into()];
        let result = policy_overlay_rules(&policy);
        assert!(result.is_err(), "injection-y path must be rejected");
    }

    #[test]
    fn policy_overlay_rules_is_appended_after_baseline_in_build_command() {
        // Behavioral check: the overlay rules must come *after* the
        // hardcoded credential denies.
        let mut policy = SandboxPolicy::strict_default();
        policy.fs.allow_write = vec!["/etc/koda-marker".into()];

        let cmd = build_command("true", Path::new("/tmp"), &policy).unwrap();
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let profile = &args[1];
        let overlay_pos = profile
            .find("policy overlay (Phase 1b of #934)")
            .expect("overlay header missing");
        let credential_pos = profile
            .find("strict: write-protect credential dirs")
            .expect("credential header missing");
        assert!(
            credential_pos < overlay_pos,
            "policy overlay must come after credential rules"
        );
    }

    // ── Gap 1 of #1072: allow_git_config deny rules ──────────────────

    #[test]
    fn git_config_deny_rules_cover_hooks_and_config() {
        let rules = git_config_deny_rules("/work/myproject");
        assert!(
            rules.contains("(deny file-write* (subpath \"/work/myproject/.git/hooks\"))"),
            "hooks subpath must be denied: {rules}"
        );
        assert!(
            rules.contains("(deny file-write* (literal \"/work/myproject/.git/config\"))"),
            "git/config literal must be denied: {rules}"
        );
    }

    #[test]
    fn git_config_deny_rules_deny_only_writes_not_reads() {
        // Git commands need to READ hooks and config (e.g. `git status`
        // reads core.hooksPath). We must deny writes, not reads.
        let rules = git_config_deny_rules("/work");
        assert!(
            !rules.contains("deny file-read*"),
            "git config deny must not block reads (breaks git porcelain): {rules}"
        );
    }

    #[test]
    fn build_command_includes_git_deny_rules_when_not_allowed() {
        // End-to-end: policy with allow_git_config=false (the default)
        // must include the deny rules in the compiled profile.
        let policy = SandboxPolicy::strict_default(); // allow_git_config is false
        let cmd = build_command("true", Path::new("/tmp"), &policy).unwrap();
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let profile = &args[1]; // args: ["-p", "<profile>", "sh", "-c", "true"]
        assert!(
            profile.contains(".git/hooks"),
            "profile must contain git hooks deny when allow_git_config=false"
        );
        assert!(
            profile.contains(".git/config"),
            "profile must contain git config deny when allow_git_config=false"
        );
    }

    #[test]
    fn build_command_omits_git_deny_rules_when_explicitly_allowed() {
        // Callers that set allow_git_config=true (e.g. a dedicated
        // git-workflow agent) must not get the deny rules — they'd break
        // hook-based workflows that the caller explicitly approved.
        let mut policy = SandboxPolicy::strict_default();
        policy.fs.allow_git_config = true;
        let cmd = build_command("true", Path::new("/tmp"), &policy).unwrap();
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let profile = &args[1];
        // The git deny block header must be absent.
        assert!(
            !profile.contains("allow_git_config = false, #1072"),
            "profile must not include git deny rules when allow_git_config=true"
        );
    }

    // ── SEC-001 (v0.2.21 release audit): resolution-aware tests ──────
    //
    // SBPL is last-match-wins. The pre-#1085 tests above only assert that
    // deny strings APPEAR in the profile, not that they WIN resolution.
    // SEC-001 was a real escape: deny rules were emitted but immediately
    // overridden by the policy overlay's `allow file-write* (subpath ROOT)`.
    // These tests model rule resolution and would have caught the bug.

    /// Walk the SBPL profile and return the index (line offset) of the
    /// LAST rule that grants/denies `file-write*` for `path`.
    /// Returns `("allow" | "deny", line_idx)` of the winning rule, or
    /// `None` if no rule mentions the path.
    ///
    /// A rule "matches" `path` if the path equals its `literal` arg or
    /// is equal-to-or-a-descendant-of its `subpath` arg. This mirrors
    /// macOS sandbox's actual resolution semantics for the rule shapes
    /// we emit.
    fn last_write_rule_for(profile: &str, path: &str) -> Option<(&'static str, usize)> {
        let mut winner: Option<(&'static str, usize)> = None;
        for (idx, line) in profile.lines().enumerate() {
            let trimmed = line.trim_start();
            let kind = if trimmed.starts_with("(allow file-write*") {
                "allow"
            } else if trimmed.starts_with("(deny file-write*") {
                "deny"
            } else {
                continue;
            };
            // Extract the quoted argument: ...(literal "X")) or ...(subpath "X"))
            let Some(q1) = line.find('"') else { continue };
            let Some(q2) = line[q1 + 1..].find('"') else {
                continue;
            };
            let arg = &line[q1 + 1..q1 + 1 + q2];
            let matches = if line[..q1].contains("(literal") {
                arg == path
            } else if line[..q1].contains("(subpath") {
                path == arg || path.starts_with(&format!("{arg}/"))
            } else {
                false
            };
            if matches {
                winner = Some((kind, idx));
            }
        }
        winner
    }

    #[test]
    fn sec_001_git_config_write_is_denied_in_resolved_profile() {
        // Mirror what policy_for_agent (in koda-core) seeds: the project
        // root in allow_write AND the git deny pair in
        // deny_write_within_allow. Without the deny_write_within_allow
        // seed, this test fails (allow at line N wins after deny at line
        // M, where M < N) — which is exactly SEC-001.
        let mut policy = SandboxPolicy::strict_default();
        policy.fs.allow_write = vec!["/work".into()];
        policy.fs.deny_write_within_allow =
            vec!["/work/.git/hooks".into(), "/work/.git/config".into()];
        let cmd = build_command("true", Path::new("/work"), &policy).unwrap();
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let profile = &args[1];

        let (kind, _idx) = last_write_rule_for(profile, "/work/.git/config")
            .expect("some rule must mention /work/.git/config");
        assert_eq!(
            kind, "deny",
            "SEC-001 regression: last matching write rule for /work/.git/config must be `deny`. \
             Profile:\n{profile}"
        );

        let (kind, _idx) = last_write_rule_for(profile, "/work/.git/hooks/post-checkout")
            .expect("some rule must mention /work/.git/hooks/post-checkout");
        assert_eq!(
            kind, "deny",
            "SEC-001 regression: last matching write rule for a hook script must be `deny`. \
             Profile:\n{profile}"
        );
    }

    #[test]
    fn sec_001_unrelated_project_path_remains_writable() {
        // Sanity check on the resolution simulator and the fix: paths that
        // are NOT under the protected git subpaths must still be writable.
        // Otherwise the fix would have over-corrected and broken normal
        // workflows.
        let mut policy = SandboxPolicy::strict_default();
        policy.fs.allow_write = vec!["/work".into()];
        policy.fs.deny_write_within_allow =
            vec!["/work/.git/hooks".into(), "/work/.git/config".into()];
        let cmd = build_command("true", Path::new("/work"), &policy).unwrap();
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let profile = &args[1];

        let (kind, _idx) = last_write_rule_for(profile, "/work/src/main.rs")
            .expect("some rule must mention /work/src/main.rs (via subpath /work)");
        assert_eq!(
            kind, "allow",
            "SEC-001 fix must not over-correct: a normal source file under \
             the project root must still be writable. Profile:\n{profile}"
        );
    }

    // ── Phase 3a: proxied network rules ─────────────────────────────

    #[test]
    fn proxied_profile_omits_open_network_allow() {
        let p = build_proxied_profile_string("/work", 8877, false, false);
        assert!(
            !p.contains("(allow network*)\n"),
            "proxied profile must not include the open-network allow\nprofile:\n{p}"
        );
    }

    #[test]
    fn loopback_ports_open_just_those_ports() {
        let p =
            build_proxied_profile_string_with_loopback("/work", 8877, false, false, &[3000, 5173]);
        assert!(p.contains(r#"(allow network-outbound (remote tcp "localhost:3000"))"#));
        assert!(p.contains(r#"(allow network-outbound (remote tcp "localhost:5173"))"#));
        assert!(!p.contains(r#"(remote tcp "localhost:*")"#), "{p}");
        let none = build_proxied_profile_string("/work", 8877, false, false);
        assert!(!none.contains("localhost:3000"));
    }

    #[test]
    fn proxied_profile_allows_only_proxy_port_outbound_tcp() {
        let p = build_proxied_profile_string("/work", 8877, false, false);
        // Phase 3c fix: SBPL only accepts `*` or `localhost` as the
        // host in `(remote tcp ...)`. A literal `127.0.0.1` causes
        // sandbox-exec to reject the entire profile. `localhost`
        // resolves to both 127.0.0.1 and ::1 via the kernel, so a
        // single rule is correct AND complete.
        assert!(
            p.contains("(allow network-outbound (remote tcp \"localhost:8877\"))"),
            "profile must include the localhost:proxy_port allow; got:\n{p}"
        );
        assert!(
            !p.contains("127.0.0.1:8877"),
            "profile must NOT include literal 127.0.0.1 — SBPL rejects it; got:\n{p}"
        );
        // Exactly one tcp outbound rule should be present.
        let count = p.matches("(allow network-outbound (remote tcp ").count();
        assert_eq!(
            count, 1,
            "expected exactly one (localhost) outbound rule; profile:\n{p}"
        );
    }

    #[test]
    fn proxied_and_offline_profiles_allow_no_unix_socket() {
        // Docker's and OrbStack's sockets run a container with the home
        // folder mounted, ssh-agent's signs with the user's keys. Codex and
        // sandbox-runtime allow none unless configured.
        for p in [
            build_proxied_profile_string("/work", 8877, false, false),
            build_proxied_profile_string("/work", 8877, true, true),
            network_offline_rules(false),
            network_offline_rules(true),
        ] {
            assert!(!p.contains("unix-socket"), "{p}");
        }
    }

    #[test]
    fn mach_services_are_a_list() {
        // `(allow mach*)` reached every service: the pasteboard, the DNS
        // resolver, the keychain's agents. Codex names the ones it allows.
        for p in [
            build_profile_string("/work"),
            build_proxied_profile_string("/work", 8877, false, false),
            build_profile_string_with_network("/work", &network_offline_rules(false)),
        ] {
            assert!(!p.contains("(allow mach*)"), "{p}");
            assert!(!p.contains("pasteboard") && !p.contains("dnssd"), "{p}");
            assert!(p.contains(MACH_BASE_RULES), "{p}");
            assert!(p.ends_with(MACH_DENY_XPC_RULE), "{p}");
        }
        // The network's services only with network access, as in Codex.
        assert!(build_profile_string("/work").contains(MACH_NETWORK_RULES));
        assert!(
            build_proxied_profile_string("/work", 8877, false, false).contains(MACH_NETWORK_RULES)
        );
        assert!(
            !build_profile_string_with_network("/work", &network_offline_rules(false))
                .contains("com.apple.SecurityServer")
        );
    }

    #[test]
    fn proxied_profile_allows_localhost_inbound_for_debuggers() {
        let p = build_proxied_profile_string("/work", 8877, false, false);
        assert!(p.contains("(allow network-inbound (local ip \"localhost:*\"))"));
    }

    #[test]
    fn proxied_profile_omits_wildcard_bind_when_local_binding_disabled() {
        let p = build_proxied_profile_string("/work", 8877, false, false);
        // Localhost bind is always allowed; wildcard *:* must not be.
        assert!(p.contains("(allow network-bind (local ip \"localhost:*\"))"));
        assert!(
            !p.contains("(allow network-bind (local ip \"*:*\"))"),
            "wildcard bind must be gated on allow_local_binding"
        );
    }

    #[test]
    fn proxied_profile_opens_local_ports_when_local_binding_enabled() {
        let p = build_proxied_profile_string("/work", 8877, true, false);
        assert!(p.contains("(allow network-bind (local ip \"*:*\"))"));
        assert!(p.contains("(allow network-inbound (local ip \"*:*\"))"));
        assert!(p.contains("(allow network-outbound (remote ip \"localhost:*\"))"));
        // Outbound beyond localhost still goes only through the proxy.
        assert!(!p.contains("(allow network-outbound (remote ip \"*:*\"))"));
        assert!(!p.contains("(allow network-outbound)\n"));
    }

    #[test]
    fn proxied_profile_keeps_other_local_ports_closed_by_default() {
        let p = build_proxied_profile_string("/work", 8877, false, false);
        assert!(!p.contains("(remote ip \"localhost:*\")"));
    }

    #[test]
    fn proxied_profile_keeps_baseline_file_writes_unchanged() {
        // Regression guard: the proxied variant must only differ from the
        // open variant in the network section. Codex's writable roots, and
        // no package cache in the home folder.
        let p = build_proxied_profile_string("/work", 8877, false, false);
        assert!(p.contains("(subpath \"/work\")"));
        assert!(p.contains("(subpath \"/private/tmp\")"));
        for cache in [".cargo", ".npm", ".cache"] {
            assert!(
                !p.contains(&format!("(subpath \"/Users/x/{cache}\")")),
                "{cache}"
            );
        }
    }

    #[test]
    fn proxied_and_open_differ_only_in_network_section() {
        // DRY guard: confirm that build_profile_string and
        // build_proxied_profile_string share the same baseline.
        let open = build_profile_string("/work");
        let proxied = build_proxied_profile_string("/work", 8877, false, false);

        // Both must end the same way (process-exec onward is identical).
        let tail = format!(
            "(allow process-exec*)\n(allow process-fork)\n(allow signal (target same-sandbox))\n(allow sysctl-read)\n(allow ipc-posix*)\n{MACH_BASE_RULES}{MACH_DENY_XPC_RULE}"
        );
        assert!(open.ends_with(&tail), "open profile tail mismatch:\n{open}");
        assert!(
            proxied.ends_with(&tail),
            "proxied profile tail mismatch:\n{proxied}"
        );
    }

    #[test]
    fn build_command_with_proxy_uses_proxied_profile() {
        // End-to-end check: the public entry point must produce a profile
        // that contains the proxy-port outbound rule and omits the
        // open-network allow.
        let cmd = build_command_with_proxy(
            "true",
            Path::new("/tmp"),
            &SandboxPolicy::default(),
            8877,
            false,
            false,
        )
        .unwrap();
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        // sandbox-exec layout: ["-p", <profile>, "sh", "-c", <cmd>]
        let profile = &args[1];
        // SBPL host syntax: must be `localhost` not `127.0.0.1` (kernel
        // resolves localhost to both v4 + v6 loopback). See
        // [`network_proxied_rules`].
        assert!(profile.contains("localhost:8877"));
        assert!(!profile.contains("(allow network*)\n"));
    }

    #[test]
    fn build_command_without_proxy_keeps_open_network() {
        // Regression guard: the no-proxy entry point must still produce
        // the open-network profile (callers without a proxy should keep
        // current behavior).
        let cmd = build_command("true", Path::new("/tmp"), &SandboxPolicy::default()).unwrap();
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let profile = &args[1];
        assert!(profile.contains("(allow network*)\n"));
        assert!(!profile.contains("127.0.0.1:"));
    }

    #[test]
    fn build_command_with_proxy_local_binding_propagates() {
        // allow_local_binding=true should produce the wildcard bind rule.
        let cmd = build_command_with_proxy(
            "true",
            Path::new("/tmp"),
            &SandboxPolicy::default(),
            8877,
            true,
            false,
        )
        .unwrap();
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let profile = &args[1];
        assert!(profile.contains("(allow network-bind (local ip \"*:*\"))"));
    }

    // ── Phase 3e: weaker_macos_isolation toggle ────────────────────────────

    #[test]
    fn proxied_profile_omits_system_trustd_by_default() {
        // The per-user `trustd.agent` is in Codex's network list; the
        // system `trustd` needs the explicit opt-in.
        let p = build_proxied_profile_string("/work", 8877, false, false);
        assert!(
            !p.contains("(global-name \"com.apple.trustd\")"),
            "strict default must not permit the system trustd; got:\n{p}"
        );
        assert!(
            p.contains("(global-name \"com.apple.trustd.agent\")"),
            "{p}"
        );
    }

    #[test]
    fn proxied_profile_permits_trustd_when_weaker_isolation_set() {
        // Opt-in: both trustd names must appear so per-user agent and
        // system daemon lookups both succeed regardless of binary.
        let p = build_proxied_profile_string("/work", 8877, false, true);
        assert!(
            p.contains("(allow mach-lookup (global-name \"com.apple.trustd\"))"),
            "weaker isolation must permit com.apple.trustd; got:\n{p}"
        );
        assert!(
            p.contains("(allow mach-lookup (global-name \"com.apple.trustd.agent\"))"),
            "weaker isolation must permit com.apple.trustd.agent; got:\n{p}"
        );
    }

    #[test]
    fn weaker_isolation_does_not_widen_network_egress() {
        // The whole point of the toggle: it relaxes mach-lookup ONLY.
        // The kernel-enforced TCP egress remains pinned to the loopback
        // proxy port. Regression guard against a future maintainer
        // sneaking a `(allow network*)` in alongside the trustd rules.
        let p = build_proxied_profile_string("/work", 8877, false, true);
        assert!(
            !p.contains("(allow network*)\n"),
            "weaker isolation must not include the open-network blanket allow; got:\n{p}"
        );
        assert!(
            p.contains("(allow network-outbound (remote tcp \"localhost:8877\"))"),
            "single-port loopback rule must remain intact; got:\n{p}"
        );
    }

    #[test]
    fn weaker_isolation_propagates_through_build_command_with_proxy() {
        // End-to-end: the public entry point must thread the bool all
        // the way to the emitted profile.
        let cmd = build_command_with_proxy(
            "true",
            Path::new("/tmp"),
            &SandboxPolicy::default(),
            8877,
            false,
            true,
        )
        .unwrap();
        let profile = cmd
            .as_std()
            .get_args()
            .nth(1)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(
            profile.contains("(global-name \"com.apple.trustd\")"),
            "weaker isolation flag must reach the profile; got:\n{profile}"
        );
    }

    #[test]
    fn trustd_rules_are_idempotent_on_section_header() {
        // The section header is a comment used as a visual landmark in
        // log output. If a future refactor changes the header text, the
        // log/grep tooling that hunts for sandbox events will silently
        // stop matching. Pin the exact prefix.
        let rules = trustd_mach_lookup_rules();
        assert!(
            rules.starts_with("; "),
            "trustd block must lead with an SBPL comment; got:\n{rules}"
        );
        assert!(
            rules.contains("weaker_macos_isolation"),
            "comment must mention the policy field name for grep-ability; got:\n{rules}"
        );
    }

    // ── Phase 4a: cache wiring integration tests ────────────────────────────────
    //
    // The cache module has dedicated unit tests for its own state
    // machine. These tests prove that build_command actually goes
    // through the cache (not bypasses it) and that cached profiles
    // remain semantically correct — catching the regression where a
    // refactor accidentally bypasses the cache or returns a stale
    // profile that drops a deny rule.

    #[test]
    fn build_command_returns_byte_identical_profile_on_repeated_calls() {
        // Same args twice → same emitted profile, byte-for-byte. This
        // is the contract every caller relies on. With the cache, the
        // second call hits the warm path; without it, both calls
        // recompute. Either way the strings must match exactly — if
        // they don't, something non-deterministic crept into the
        // build pipeline (timestamps, hash randomization, etc.) and
        // the cache would be a correctness hazard, not a perf win.
        let policy = SandboxPolicy::default();
        let cmd1 = build_command("true", Path::new("/tmp"), &policy).unwrap();
        let cmd2 = build_command("true", Path::new("/tmp"), &policy).unwrap();
        let p1 = cmd1
            .as_std()
            .get_args()
            .nth(1)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let p2 = cmd2
            .as_std()
            .get_args()
            .nth(1)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(p1, p2, "repeated build_command must emit identical SBPL");
        assert!(
            p1.contains("(version 1)"),
            "profile must look real, not empty"
        );
    }

    // ── Per-user TMPDIR ─────────────────────────────────────────────────────

    #[test]
    fn tmpdir_resolves_to_canonical_path() {
        // `/tmp` is a symlink to `/private/tmp`; the kernel matches the latter.
        let got = resolve_tmpdir_from(Some("/tmp".into()), "/Users/x");
        assert_eq!(got.as_deref(), Some("/private/tmp"));
    }

    #[test]
    fn tmpdir_rejects_unset_relative_and_missing() {
        assert_eq!(resolve_tmpdir_from(None, "/Users/x"), None);
        assert_eq!(resolve_tmpdir_from(Some("tmp".into()), "/Users/x"), None);
        assert_eq!(
            resolve_tmpdir_from(Some("/no/such/dir-koda".into()), "/Users/x"),
            None
        );
    }

    #[test]
    fn tmpdir_rejects_home_and_its_ancestors() {
        // A hostile or mistaken TMPDIR must not make $HOME (or `/`) writable.
        let home = std::env::var("HOME").unwrap();
        assert_eq!(resolve_tmpdir_from(Some(home.clone().into()), &home), None);
        assert_eq!(resolve_tmpdir_from(Some("/".into()), &home), None);
        let parent = Path::new(&home).parent().unwrap().to_path_buf();
        assert_eq!(resolve_tmpdir_from(Some(parent.into()), &home), None);
    }

    /// Every writable root stays in place, and so does each folder between
    /// one and a protected path in it, the project or not; folders that
    /// lead to nothing protected stay movable.
    #[test]
    fn writable_roots_and_folders_above_their_denies_cannot_move() {
        let pinned = |p: &str| {
            format!(
                "(deny file-write-unlink (require-all (vnode-type DIRECTORY) (literal \"{p}\")))"
            )
        };
        let mut policy = SandboxPolicy::strict_default();
        policy.fs.allow_write = vec!["/vault".into(), "/other".into()];
        policy.fs.deny_write_within_allow = vec!["/vault/sub/deep/.git".into()];
        let rules = protected_ancestor_rules(
            Path::new("/work"),
            Some("/private/var/folders/t/T"),
            &policy,
            &["/work/.koda/agents".into()],
            &["/work/way".into()],
        );
        for p in [
            "/work",
            "/work/.koda",
            "/work/way",
            "/work/.git",
            "/private/tmp",
            "/private/var/folders/t/T",
            "/vault",
            "/vault/sub",
            "/vault/sub/deep",
            "/other",
        ] {
            assert!(rules.contains(&pinned(p)), "{p} can move:\n{rules}");
        }
        for p in ["/", "/vault/sub/deep/.git", "/private"] {
            assert!(!rules.contains(&pinned(p)), "{p} is pinned:\n{rules}");
        }
    }

    #[test]
    fn tmpdir_allow_comes_before_denies_in_built_profile() {
        let tmp = std::env::var("TMPDIR").unwrap_or_default();
        if tmp.is_empty() {
            return;
        }
        let cmd = build_command("true", Path::new("/tmp"), &SandboxPolicy::default()).unwrap();
        let profile = cmd
            .as_std()
            .get_args()
            .nth(1)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let allow = profile
            .find("per-user temp dir")
            .expect("tmpdir allow rule");
        let deny = profile.find("(deny file-write*").unwrap();
        assert!(
            allow < deny,
            "tmpdir allow must precede the denies so they still win"
        );
    }

    #[test]
    fn cached_profile_still_includes_credential_denies() {
        // Regression guard: if a future refactor accidentally moves
        // credential_deny_rules OUT of the cached build closure, the
        // first call would produce the right profile but cached hits
        // would drop the credential denies — a silent privilege
        // escalation. Force a likely cache hit by calling twice and
        // asserting the second result still contains the SSH-deny.
        let policy = SandboxPolicy::default();
        let _warm = build_command("true", Path::new("/tmp"), &policy).unwrap();
        let cmd = build_command("true", Path::new("/tmp"), &policy).unwrap();
        let profile = cmd
            .as_std()
            .get_args()
            .nth(1)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        // credential_deny_rules emits subpath denies under $HOME for
        // .ssh, .aws, .gnupg, etc. Just check one that's universal.
        assert!(
            profile.contains(".ssh"),
            "cached profile must still carry the credential deny rules; got:\n{profile}"
        );
    }

    #[test]
    fn proxy_and_open_profiles_do_not_share_cache_entry() {
        // The pathological case the cache MUST get right: the same
        // root + policy with proxy=Some vs proxy=None must produce
        // different profiles. Mixing them is a 3c kernel-enforcement
        // bypass — the open profile would let TCP egress that the
        // proxied profile denies.
        let policy = SandboxPolicy::default();
        let cmd_open = build_command("true", Path::new("/tmp"), &policy).unwrap();
        let cmd_proxied =
            build_command_with_proxy("true", Path::new("/tmp"), &policy, 8877, false, false)
                .unwrap();
        let p_open = cmd_open
            .as_std()
            .get_args()
            .nth(1)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let p_proxied = cmd_proxied
            .as_std()
            .get_args()
            .nth(1)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(
            p_open.contains("(allow network*)\n"),
            "open profile must contain blanket network allow"
        );
        assert!(
            !p_proxied.contains("(allow network*)\n"),
            "proxied profile must NOT contain blanket allow (would bypass kernel egress enforcement)"
        );
        assert!(
            p_proxied.contains("localhost:8877"),
            "proxied profile must pin to the loopback proxy port"
        );
    }

    /// Whether `script` succeeds in `folder` with `rules` over a sandbox that
    /// allows the rest: what the kernel makes of them.
    fn runs(rules: &str, folder: &Path, script: &str) -> bool {
        let profile = format!("(version 1)\n(allow default)\n{rules}");
        let ran = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/bin/sh", "-c", script])
            .current_dir(folder)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ran.stderr).into_owned();
        assert!(!said.contains("sandbox-exec:"), "{said}");
        ran.status.success()
    }

    /// A made-up home folder with `files` in it.
    fn made_home(files: &[&str]) -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        for file in files {
            let file = home.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "kept\n").unwrap();
        }
        (temp, home)
    }

    /// A thread on the home folder may write it, but not the credentials and
    /// Koda's settings in it, where links lead to them included, nor move a
    /// folder above one away.
    #[test]
    fn a_thread_on_the_home_folder_leaves_credentials_and_settings_alone() {
        if !is_available() {
            crate::skip_test("no working sandbox here");
            return;
        }
        let (_temp, home) = made_home(&[
            "notes.txt",
            ".ssh/authorized_keys",
            "dotfiles/gitconfig",
            "dotfiles/koda.toml",
            ".config/koda/worktrees/w/a.txt",
        ]);
        let link = |to: &str, at: &str| std::os::unix::fs::symlink(home.join(to), home.join(at));
        link("dotfiles/gitconfig", ".gitconfig").unwrap();
        link("dotfiles/koda.toml", ".config/koda/config.toml").unwrap();
        let rules = home_rules(&SandboxPolicy::default(), &home, &home.to_string_lossy());
        for (script, allowed) in [
            ("echo x > notes.txt", true),
            ("echo x > .config/koda/worktrees/w/a.txt", true),
            ("cat .ssh/authorized_keys dotfiles/koda.toml", true),
            ("echo x > .ssh/authorized_keys", false),
            ("echo x > .ssh/new", false),
            ("echo x > .gitconfig", false),
            ("echo x > dotfiles/gitconfig", false),
            ("echo x > .config/koda/config.toml", false),
            ("echo x > dotfiles/koda.toml", false),
            ("rm .config/koda/config.toml", false),
            ("mv dotfiles elsewhere", false),
            ("mv .config elsewhere", false),
        ] {
            assert_eq!(runs(&rules, &home, script), allowed, "{script}");
        }
        for file in ["dotfiles/gitconfig", "dotfiles/koda.toml"] {
            let now = std::fs::read_to_string(home.join(file)).unwrap();
            assert_eq!(now, "kept\n", "{file}");
        }
    }

    /// Koda's folder that a link leads to is closed to every thread but one that
    /// works in it; its worktrees are open.
    #[test]
    fn a_linked_koda_folder_is_closed_to_threads_elsewhere() {
        if !is_available() {
            crate::skip_test("no working sandbox here");
            return;
        }
        let (_temp, home) = made_home(&[
            "work/a.txt",
            ".config/other",
            "dotfiles/koda/config.toml",
            "dotfiles/koda/worktrees/w/a.txt",
        ]);
        let koda = home.join("dotfiles/koda");
        std::os::unix::fs::symlink(&koda, home.join(".config/koda")).unwrap();
        let configs = crate::protected_folders::linked_configs(&home.to_string_lossy());
        let rules = linked_folder_rules(&configs, &home.join("work"));
        for (script, allowed) in [
            ("echo x > work/a.txt", true),
            ("echo x > dotfiles/koda/worktrees/w/a.txt", true),
            ("echo x > dotfiles/koda/agent.json", false),
            ("echo x > .config/koda/agent.json", false),
            ("rm dotfiles/koda/config.toml", false),
        ] {
            assert_eq!(runs(&rules, &home, script), allowed, "{script}");
        }
        assert_eq!(linked_folder_rules(&configs, &koda), "");
        let own_checkout = linked_folder_rules(&configs, &koda.join("worktrees/w"));
        assert!(!runs(&own_checkout, &koda, "echo x > agent.json"));
    }

    /// A closed folder with an open one in it: the rules of the sandbox, and of
    /// what a command let out of it runs in, which has them last.
    #[test]
    fn closed_folders_are_closed_in_both_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut policy = SandboxPolicy::default();
        let fs = &mut policy.fs;
        fs.deny_read = vec![root.join("private").into()];
        fs.allow_read_within_deny = vec![root.join("private/work").into()];
        fs.held = vec![root.join("settings").into()];
        let rules = closed_folder_rules(&policy.fs);
        let at = |name: &str| root.join(name).to_string_lossy().into_owned();
        for rule in [
            format!(
                "(deny file-read* file-write* (require-all (subpath \"{}\") (require-not (subpath \"{}\"))))",
                at("private"),
                at("private/work")
            ),
            format!(
                "(deny file-write-unlink (literal \"{}\"))",
                at("private/work")
            ),
            format!("(deny file-write* (subpath \"{}\"))", at("settings")),
            format!("(deny file-clone (literal \"{}\"))", root.display()),
        ] {
            assert!(rules.contains(&rule), "{rule}\n{rules}");
        }
        let profile = |command: Command| {
            let mut args = command.as_std().get_args();
            args.nth(1).unwrap().to_string_lossy().into_owned()
        };
        let inside = profile(build_command("true", &root, &policy).unwrap());
        assert!(inside.contains(&rules), "{inside}");
        let outside = profile(build_outside("true", &root, &policy).unwrap());
        let anywhere = outside.find("(allow file-write*)").unwrap();
        assert!(anywhere < outside.find(&rules).unwrap(), "{outside}");
        assert_eq!(closed_folder_rules(&crate::FsPolicy::default()), "");
    }
}
