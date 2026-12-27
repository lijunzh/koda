//! Process sandboxing for the Bash tool — thin shim over [`koda_sandbox`].
//!
//! Phase 0 of #934 lifted the actual sandbox logic into the standalone
//! `koda-sandbox` crate. This module preserves the in-tree API so the
//! existing call sites (`tools/shell.rs`, `tools/mod.rs`, `trust.rs`)
//! don't have to change.
//!
//! ## Public API
//!
//! - [`build_with_loopback`](crate::sandbox::build_with_loopback) — main entry point, used by
//!   `tools/shell.rs` and `koda-server`'s `command/exec`
//! - [`is_available`](crate::sandbox::is_available) — used by `trust.rs`: with no sandbox, Auto asks before every command and edit, and Plan refuses commands
//! - [`is_fully_denied`](crate::sandbox::is_fully_denied) — used by `tools/mod.rs` for in-process Read/Edit
//!   parity with the kernel sandbox (#882, #898)
//!
//! ## Behavior
//!
//! Every mode has the same kernel-enforced baseline (credential
//! write-protection + full deny on `~/.config/koda/db`) when a platform
//! backend exists, and its own [`koda_sandbox::SandboxPolicy`] on top: Auto's
//! can write the project, Plan's can't. When the backend is missing (e.g.
//! `bwrap` not installed on Linux, unsupported OS), Auto asks before every
//! command and change, and Plan refuses commands.

// `is_fully_denied` is intentionally pub(crate) but worth linking from
// these module docs for any koda-core developer reading them.
#![allow(rustdoc::private_intra_doc_links)]

use anyhow::Result;
use koda_sandbox::{
    DependencyReport, SandboxPolicy, SandboxRuntime, SandboxTransformRequest, ca_bundle_for_policy,
    current_runtime, is_available as ks_is_available, proxy_env_vars,
};

/// Re-export so callers don't have to add a direct dependency on
/// `koda-sandbox` just to read the report.
pub use koda_sandbox::DependencyReport as SandboxDependencyReport;
use std::path::Path;
use std::sync::OnceLock;
use tokio::process::Command;

/// Returns `true` if the platform sandbox backend is available.
///
/// Used by the trust layer to reject Auto when the sandbox is
/// unavailable (#860/#1259). Cached after first probe.
pub fn is_available() -> bool {
    ks_is_available()
}

/// Detailed sandbox health report — backend identifier, availability,
/// and a human-readable reason when unavailable.
///
/// Consumed by:
///   - `parse_top_level_trust_mode` to enrich the Auto-refusal error
///     with a platform-specific install hint (#860 / #1259).
///   - `koda --version` for one-line sandbox state (bug-report aid).
///   - The TUI status bar's sandbox indicator.
///
/// This is a thin wrapper over the sandbox runtime's own health
/// check; it exists in `koda-core::sandbox` so callers don't need
/// to depend on `koda-sandbox` directly (DRY: one re-export point).
pub fn dependency_report() -> DependencyReport {
    current_runtime().check_dependencies()
}

/// Where a command would run, for the words of a prompt: `outside` is whether it
/// asks to leave the sandbox.
pub(crate) fn place(outside: bool) -> koda_command::reading::Place {
    use koda_command::reading::Place;
    match (is_available(), outside) {
        (false, _) => Place::NoSandbox,
        (true, true) => Place::Outside,
        (true, false) => Place::Inside,
    }
}

/// What the person can do where there is no sandbox, for the model to pass on.
pub fn remedy() -> &'static str {
    if cfg!(target_os = "macos") {
        "start Koda outside the sandbox it runs in"
    } else {
        "install the sandbox"
    }
}

/// Platform-specific install hint for an unavailable sandbox backend.
///
/// Returns a multi-line string describing how to install/enable the
/// named backend, or what Koda does without one when no install path
/// exists. Pure formatter — takes a backend identifier (from
/// [`DependencyReport::backend`]) and returns text. No I/O, no
/// platform probing.
///
/// The host puts it in `state/read`'s sandbox report, which the TUI and
/// `/feedback` show (#1259 follow-up: replaced the dedicated `koda doctor`
/// subcommand, whose only substantive output was sandbox readiness).
///
/// Kept tiny on purpose: the real install instructions live in
/// `docs/src/sandbox.md` — this is the one-line nudge so a user
/// staring at a startup error knows what to type next.
///
/// # Examples
///
/// ```
/// use koda_core::sandbox::setup_hint;
///
/// let hint = setup_hint("bwrap");
/// assert!(hint.contains("apt install bubblewrap"));
/// assert!(hint.contains("asks before every"));
/// ```
pub fn setup_hint(backend: &str) -> String {
    match backend {
        "bwrap" => "  Install bubblewrap:\n\
             Debian/Ubuntu:  sudo apt install bubblewrap\n\
             Fedora/RHEL:    sudo dnf install bubblewrap\n\
             Arch:           sudo pacman -S bubblewrap\n\
           Until then Koda asks before every command and edit.\n"
            .to_string(),
        "seatbelt" => "  Seatbelt is built into macOS. If it's reporting unavailable,\n\
           the `sandbox-exec` binary is missing from /usr/bin \u{2014} file an issue.\n\
           Until then Koda asks before every command and edit.\n"
            .to_string(),
        // `none` on macOS: Koda runs inside another sandbox.
        _ if cfg!(target_os = "macos") => {
            "  Koda itself runs in a macOS sandbox, and macOS allows no other within it.\n\
           Start Koda outside it, after `koda serve --stop` if one is running. Until\n\
           then Koda asks before every command and edit.\n"
                .to_string()
        }
        // `none` backend = unknown platform (Windows pre-sandbox-port,
        // exotic Unixes). No install path: Koda asks before every command and edit.
        _ => format!(
            "  No kernel sandbox backend exists for this platform ({}).\n\
           Koda asks before every command and edit.\n",
            std::env::consts::OS
        ),
    }
}

/// Re-export of [`koda_sandbox::is_fully_denied`] for in-process file tools.
///
/// "Fully denied" means both reads **and** writes are blocked. Currently
/// only `~/.config/koda/db` is fully denied — see the koda-sandbox docs
/// for the rationale and the `HOME=unset` defense-in-depth path (#898).
pub(crate) fn is_fully_denied(path: &Path) -> bool {
    koda_sandbox::is_fully_denied(path)
}

/// Build a `tokio::process::Command` that runs `sh -c "{command}"` inside
/// the appropriate sandbox.
///
/// The `_trust` argument is currently unused — all trust modes use the
/// same strict kernel-enforced baseline. Phase 1 of #934 will diverge
/// per-mode policies through this entry point.
///
/// The `proxy_port` argument is the loopback port of the in-process HTTP
/// CONNECT proxy spawned by [`crate::thread::KodaThread`] (Phase 3b of
/// #934). When `Some`, the canonical env-var bouquet
/// (`HTTPS_PROXY`, `HTTP_PROXY`, `NO_PROXY`, lowercase variants) is
/// attached to the Command so well-behaved HTTP clients (curl, gh, npm,
/// pip, cargo, go, node, python) route their traffic through the proxy.
/// `None` preserves the pre-3b unfiltered behavior.
///
/// The `socks5_port` argument is the loopback port of the in-process
/// SOCKS5 proxy (Phase 3d.1 of #934). When `Some`, `ALL_PROXY` and
/// `all_proxy` are appended pointing at `socks5h://127.0.0.1:port` so
/// raw-TCP clients (git over ssh, gRPC tools) that ignore `HTTPS_PROXY`
/// route through hostname-filtered SOCKS5 instead of dialing direct.
/// `None` omits both vars; clients fall back to whatever they'd do
/// without `ALL_PROXY` (typically: dial direct, get filtered out by
/// the kernel-enforced sandbox layer where present).
///
/// Falls back to unsandboxed execution with a one-time warning when the
/// platform sandbox backend is unavailable. The sandbox is best-effort:
/// we never block the user just because the kernel enforcement layer is
/// missing.
///
/// `loopback` lets the command also reach Koda's own background servers on
/// localhost ([`crate::tools::bg_process::BgRegistry::loopback`]); see
/// [`koda_sandbox::Loopback`].
pub fn build_with_loopback(
    command: &str,
    project_root: &Path,
    trust: &crate::trust::TrustMode,
    policy: &SandboxPolicy,
    proxy_port: Option<u16>,
    socks5_port: Option<u16>,
    loopback: &koda_sandbox::Loopback,
) -> Result<Command> {
    let runtime = current_runtime();
    warn_if_unavailable_once(runtime.as_ref());
    anyhow::ensure!(
        policy.fs.deny_read.is_empty() || is_available(),
        "This thread has closed folders, and there is no sandbox here to keep a command out of \
         them, so it didn't run."
    );

    // No kernel sandbox here: the command runs without one, which is why
    // every command asks first on such a machine (`trust::check_tool`), as
    // Claude Code asks with its sandbox off.
    let _ = trust;

    // Phase 5 of #934 (PR-1): policy is now plumbed in from the caller
    // instead of synthesized here as `strict_default()`. This is the
    // first step in making per-agent / per-tool capability variation
    // possible. Today every caller still passes `strict_default()` so
    // behavior is byte-for-byte unchanged — PR-2 introduces real
    // construction logic; PR-3 adds resource-limit + compose() callers.
    // An offline command has no proxy to reach.
    let (proxy_port, socks5_port) = if policy.net.offline {
        (None, None)
    } else {
        (proxy_port, socks5_port)
    };
    let req = SandboxTransformRequest {
        command,
        project_root,
        policy,
        // Phase 3c: thread the proxy port into the kernel sandbox so
        // the seatbelt SBPL denies any TCP outbound that doesn't
        // target 127.0.0.1:proxy_port. Belt-and-suspenders alongside
        // the env-var bouquet (which catches well-behaved clients)
        // so even ill-behaved binaries that ignore `HTTPS_PROXY`
        // can't escape via direct TCP. On Linux this is a no-op
        // until 3c.1 ships kernel-enforcement (slirp4netns / similar).
        proxy_port,
        loopback,
    };

    // A sandbox that is there but can't be set up for this command (a
    // path the profile can't name, Linux's stage 2 missing) refuses the
    // command: running it unsandboxed would drop the file and network
    // limits and the environment scrub in every mode, Auto included.
    let mut cmd = runtime
        .transform(req)
        .map_err(|e| {
            anyhow::anyhow!("Couldn't set up the sandbox for this command, so it didn't run: {e}")
        })?
        .command;

    // Phase 5 PR-6b of #934: apply trust-derived resource limits via
    // setrlimit(2) in the child between fork and exec. Backstops the
    // wall-time ceiling for cases that wall-time can't catch (CPU
    // busy-loops that block signal delivery, malloc bombs that exhaust
    // memory before wall expires, fork bombs that exhaust FDs before
    // any wall-time tick fires). Applied whichever runtime built the
    // command, so a machine with no kernel sandbox doesn't silently drop
    // this layer too — defense in depth between layers, not just inside one. No-op when no limits are set
    // (the common case today; only Auto trust mode populates them).
    koda_sandbox::rlimits::apply_to_command(&mut cmd, &policy.limits);

    // Attach the proxy env-var bouquet last so it overrides anything
    // the sandbox builder set (the builder doesn't touch HTTPS_PROXY,
    // but belt-and-suspenders). The CA bundle, when policy.net.mitm
    // is configured (Phase 3g of #934), advertises the corp PKI to
    // sandboxed subprocesses via SSL_CERT_FILE / NODE_EXTRA_CA_CERTS
    // / REQUESTS_CA_BUNDLE / CURL_CA_BUNDLE — see
    // [`koda_sandbox::proxy::env::proxy_env_vars`] for the full key
    // matrix and which runtime cares about which key.
    if let Some(port) = proxy_port {
        let ca = ca_bundle_for_policy(&policy.net);
        for (k, v) in proxy_env_vars(port, ca) {
            cmd.env(k, v);
        }
    }

    // 3d.2: append the SOCKS5 bouquet (ALL_PROXY + lowercase) when the
    // thread has a SOCKS5 proxy spawned. Independent of `proxy_port` —
    // a thread can have either, both, or neither, though in practice
    // [`crate::thread::KodaThread`] spawns them as a pair.
    if let Some(port) = socks5_port {
        for (k, v) in koda_sandbox::socks5_env_vars(port) {
            cmd.env(k, v);
        }
    }

    Ok(cmd)
}

/// Build a `tokio::process::Command` that runs `sh -c "{command}"` outside
/// the sandbox: no kernel profile and not through Koda's proxy, so it
/// reaches whatever the user's own shell would, such as a git server over SSH
/// or a host on the local network. Only for a Bash call the user approved with
/// `outside_sandbox` (see `tools::shell`). The policy's resource limits still
/// apply, and so does the environment scrub (#1228), so API keys and tokens
/// still don't reach the command. Two things are added back whole, since a
/// command leaves the sandbox to use them: `SSH_AUTH_SOCK`, for git over SSH
/// with keys an agent holds, and the user's proxy, with the login its address
/// may hold.
///
/// # Errors
///
/// With closed folders in the policy the command runs in a sandbox that closes
/// little else ([`koda_sandbox::outside`]), and not at all where there is none.
pub fn build_unsandboxed(
    command: &str,
    project_root: &Path,
    policy: &SandboxPolicy,
) -> Result<Command> {
    let mut cmd = if policy.fs.deny_read.is_empty() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(command).current_dir(project_root);
        koda_sandbox::env::scrub(&mut cmd, command);
        cmd
    } else {
        koda_sandbox::outside::build_command(command, project_root, policy)?
    };
    let proxy = koda_sandbox::env::PROXY_VARS;
    for name in proxy.iter().chain(&["SSH_AUTH_SOCK"]) {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    koda_sandbox::rlimits::apply_to_command(&mut cmd, &policy.limits);
    Ok(cmd)
}

/// Construct the [`SandboxPolicy`] that should govern a given agent's
/// tool invocations.
///
/// Phase 5 PR-2 of #934 established the constructor and its call sites.
/// PR-3 starts populating it: every trust mode now ships with a
/// non-empty `limits.wall_time_secs` so the Bash dispatch path picks up
/// a per-agent default deadline (precedence: explicit `timeout` arg >
/// policy default > legacy hardcoded fallback). Other resource limits
/// (CPU, RSS, FDs, output) stay `None` until the runtime grows actual
/// enforcement code — the policy field exists, but no setter populates
/// it yet (YAGNI: don't promise a limit we can't enforce).
///
/// ## Per-trust defaults (today, intentionally conservative)
///
/// | Trust | wall_time_secs | rationale                                                  |
/// |-------|----------------|------------------------------------------------------------|
/// | Plan  | 120            | Claude Code's default, as in every mode.                   |
/// | Auto  | 120            | Raised from 60 in November 2026: eval runs asked for more than 300s often, for builds and tests. |
///
/// Tuning per-trust differently is deliberately deferred — PR-3's job
/// is the *lift* (make limits policy-driven, not hardcoded), not the
/// retune. We change values once we have data; we change *where the
/// values live* now so the change is one-line later.
pub fn policy_for_agent(trust: crate::trust::TrustMode, project_root: &Path) -> SandboxPolicy {
    let mut policy = SandboxPolicy::strict_default();
    policy.limits.wall_time_secs = Some(match trust {
        crate::trust::TrustMode::Plan | crate::trust::TrustMode::Auto => 120,
    });
    // Gap 3 of #1072 (PR-4 of #934): seed allow_write with the canonical
    // project root so the composition lattice accurately reflects what the
    // kernel baseline already grants.  Without this, compose()'s intersection
    // rule for allow_write is vacuously correct but has no observable effect:
    // intersect([], []) == [] regardless of what the baseline sandbox does.
    //
    // Canonicalize so symlink-based project roots don't produce a different
    // key than their realpath counterpart.  Falls back to the raw path on
    // non-existent roots — sub-agent dispatch can build policy before its
    // workspace is materialized (the test "does not panic on nonexistent
    // project root" pins this contract).
    //
    // Plan is included too, then denied the whole root below: its
    // read-only promise is enforced by the trust layer first, and the
    // kernel backs it up.
    let canonical_root = project_root
        .canonicalize()
        .unwrap_or_else(|_| project_root.to_path_buf());
    policy.fs.allow_write = vec![canonical_root.clone().into()];

    // SEC-001 (v0.2.21 release audit): Gap 1 of #1072 was silently
    // neutralized on Seatbelt because the pre-overlay
    // `git_config_deny_rules` were emitted BEFORE the policy overlay's
    // `allow_write (subpath ROOT)`, and SBPL is last-match-wins. So the
    // canonical resolution for `{ROOT}/.git/config` was
    // `allow → deny → allow` → write permitted.
    //
    // Fix: seed `deny_write_within_allow` with the same git paths.
    // Both backends emit `deny_write_within_allow` AFTER `allow_write`
    // in their overlay (seatbelt: policy_overlay_rules, bwrap: Layer 4),
    // so these denies WIN the last-match resolution and actually enforce
    // the protection claimed by #1073.
    //
    // The pre-overlay `git_config_deny_rules` / `apply_git_config_deny`
    // calls are now redundant on the deny side but kept because the bwrap
    // variant has a side effect (pre-creating `.git/hooks` to close the
    // SEC-002 TOCTOU window). Cleanup of the redundant deny emission is a
    // separate refactor — security fix stays minimal.
    //
    // In a worktree `.git` is a file pointing at the real one, so those paths
    // can't exist and bwrap can't start on a read-only bind of them.
    // [`git_file_denies`] protects what's really there.
    // `.git` is read-only, as Codex's workspace-write sandbox keeps it
    // (`protocol/src/permissions.rs`): a command can read the history
    // (`git status`, `log`, `diff`), and one that changes the repository
    // (`git add`, `commit`, `checkout`) asks to leave the sandbox. That also
    // keeps out hooks, `config` and its programs, which git runs outside the
    // sandbox at the next commit.
    if !policy.fs.allow_git_config {
        let git = canonical_root.join(".git");
        policy.fs.deny_write_within_allow = if git.is_file() {
            git_file_denies(&git).into_iter().map(Into::into).collect()
        } else {
            git_folder_denies(git).into_iter().map(Into::into).collect()
        };
    }
    policy.fs.deny_write_within_allow.extend(
        koda_folder_denies(&canonical_root)
            .into_iter()
            .map(Into::into),
    );

    // Plan is read-only, and the kernel enforces it too: the project root
    // goes on the write-deny list, which both backends apply after the
    // allow list (seatbelt last-match-wins, bwrap a later `--ro-bind`), so
    // a Bash command `BashTool::classify` wrongly judged read-only still
    // can't change the project. Codex's `exec` gets the same guarantee
    // from its read-only sandbox. Temp directories stay writable:
    // read-only commands such as `git log` or `rg` may use them, and they
    // hold none of the user's work.
    if trust == crate::trust::TrustMode::Plan {
        policy
            .fs
            .deny_write_within_allow
            .push(canonical_root.into());
        // No network either, as Codex's read-only policy: a host the user
        // allowed may be GitHub, and a `gh` or `git push` there changes
        // things as surely as a write does.
        policy.net.offline = true;
    }

    policy
}

/// What a command in `root` mustn't write in `.koda`: the agent definitions
/// and skills, which decide what the next thread runs.
///
/// The backends write-protect those of the folder a command runs in. In the
/// policy they also hold for a sub-agent in a worktree of its own, which may
/// write its parent's project. On macOS that takes in every link they lead
/// through and where they end, since the kernel sees only that path.
///
/// A `.koda` that isn't a folder of its own (missing, or a link) is denied
/// whole, as Codex denies a missing `.codex` in the workspace
/// (`protect_missing_dot_codex`): a command could otherwise make it a link to
/// a folder it writes, or rename one into place, and put agents there that no
/// deny names. Making it is left to the person, outside the sandbox. Not on
/// Linux, where bwrap can't bind a path that doesn't exist and makes
/// `.koda/agents` and `.koda/skills` before each command itself.
fn koda_folder_denies(root: &Path) -> Vec<std::path::PathBuf> {
    let koda = root.join(".koda");
    let resolved = koda.canonicalize().ok().filter(|r| *r != koda);
    let mut denied = Vec::new();
    let own_folder = std::fs::symlink_metadata(&koda).is_ok_and(|m| m.is_dir());
    if !own_folder && !cfg!(target_os = "linux") {
        denied.push(koda.clone());
    }
    if cfg!(target_os = "macos") {
        denied.extend(koda_sandbox::protected_folders::protected_paths(root));
        return denied;
    }
    for rel in koda_sandbox::defaults::PROTECTED_PROJECT_SUBDIRS {
        let logical = root.join(rel);
        let name = logical.file_name().map(std::path::PathBuf::from);
        let target = resolved.as_ref().zip(name).map(|(r, n)| r.join(n));
        for path in std::iter::once(logical).chain(target) {
            // bwrap binds only what exists.
            if !cfg!(target_os = "linux") || path.is_dir() {
                denied.push(path);
            }
        }
    }
    denied
}

/// `policy` with the user's notes vault writable, its `.git` aside: an Auto
/// command's sandbox once the person allowed the vault for the thread
/// ([`crate::trust::notes_vault_key`]), as Codex adds a granted root to the
/// sandbox's writable roots. The vault is resolved through symlinks, as the
/// project root is, and its `.git` stays read-only as the project's does.
/// The parent's denies stay: both backends apply `deny_write_within_allow`
/// after `allow_write`, so a sub-agent's composed policy isn't widened past
/// what its denies keep out.
pub fn with_writable_vault(policy: &SandboxPolicy, vault: &Path) -> SandboxPolicy {
    let mut policy = policy.clone();
    let vault = vault.canonicalize().unwrap_or_else(|_| vault.to_path_buf());
    let git = vault.join(".git");
    let git_denies = if git.is_file() {
        git_file_denies(&git)
    } else if git.is_dir() || !cfg!(target_os = "linux") {
        // Seatbelt denies a path that doesn't exist yet, so a `git init`
        // there can't add hooks. bwrap binds only what exists.
        git_folder_denies(git)
    } else {
        Vec::new()
    };
    policy.fs.allow_write.push(vault.into());
    policy
        .fs
        .deny_write_within_allow
        .extend(git_denies.into_iter().map(Into::into));
    policy
}

/// A `.git` folder, and where it leads when it is a link: Seatbelt judges a
/// write by the real path, so a rule on the link's own name closes only that.
/// On Linux the link itself can still be replaced: there is no mounting over it.
fn git_folder_denies(git: std::path::PathBuf) -> Vec<std::path::PathBuf> {
    let real = git.canonicalize().ok().filter(|real| *real != git);
    std::iter::once(git).chain(real).collect()
}

/// What a child mustn't write when `.git` is a file, as in a worktree or a
/// submodule: the pointer, and the metadata it leads to that git trusts.
///
/// Koda runs git here outside the sandbox when it releases a workspace, and
/// these decide what that git executes. Rewriting the pointer or `commondir`
/// would choose its hooks. Being outside the child's root doesn't protect
/// them, since temp and cache roots are writable: a repo under `/tmp` is.
///
/// Call this before the child starts. It reads what git just wrote, not
/// anything the child could have touched.
///
/// With `extensions.worktreeConfig` on, git reads `config.worktree` if it's
/// there, and a new worktree doesn't have one. Denying a file that doesn't exist
/// wouldn't stop a child adding it, with a `filter.*.clean` of its choosing, so
/// each is created empty here. Git treats that the same as no file.
fn git_file_denies(git_file: &Path) -> Vec<std::path::PathBuf> {
    let mut denied = vec![git_file.to_path_buf()];
    let Some(git_dir) = git_dir_of(git_file) else {
        tracing::warn!("Can't read {}; protecting only that", git_file.display());
        return denied;
    };
    // A worktree shares its config and hooks with the main repo. A submodule
    // has neither a `commondir` nor anything to share.
    let common = std::fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .and_then(|dir| git_dir.join(dir.trim()).canonicalize().ok())
        .unwrap_or_else(|| git_dir.clone());

    // bwrap needs a source to bind, and a child mustn't be able to add this.
    let hooks = common.join("hooks");
    let _ = std::fs::create_dir_all(&hooks);

    let worktree_configs = [
        common.join("config.worktree"),
        git_dir.join("config.worktree"),
    ];
    for config in &worktree_configs {
        // `create_new` fails on any existing path, and doesn't follow a link.
        let created = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(config);
        if let Err(e) = created
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            tracing::warn!("Can't create {}: {e}", config.display());
        }
    }

    // The whole of both, as a repository's own `.git` is read-only.
    denied.extend([git_dir.clone(), common.clone()]);
    denied.extend(
        [common.join("config"), hooks]
            .into_iter()
            .chain(worktree_configs)
            .chain([git_dir.join("commondir"), git_dir.join("gitdir")])
            // Not `exists`, which would drop a dangling link. bwrap then refuses
            // to start, rather than the child writing through it.
            .filter(|path| path.symlink_metadata().is_ok()),
    );
    denied.sort();
    denied.dedup();
    denied
}

/// The directory a `.git` file points at.
fn git_dir_of(git_file: &Path) -> Option<std::path::PathBuf> {
    let pointer = std::fs::read_to_string(git_file).ok()?;
    let target = pointer.strip_prefix("gitdir:")?.trim();
    git_file.parent()?.join(target).canonicalize().ok()
}

/// Compute a sub-agent's effective policy by composing the parent's
/// active policy with the sub-agent's per-trust derivation.
///
/// Phase 5 PR-4 of #934. Convenience wrapper over
/// [`policy_for_agent`] + [`SandboxPolicy::compose`] so the dispatch
/// site stays a one-liner and the policy-derivation logic is unit-
/// testable in isolation (the full async dispatch path is awkward to
/// drive from a unit test).
///
/// Parent-policy passing convention: callers without a meaningful
/// parent (top-level invocations, bg-spawned agents whose parent has
/// already returned) pass [`SandboxPolicy::strict_default`] — that's
/// the algebraic identity for the union/AND/min rules in `compose`,
/// so it has the effect of "child policy wins".
///
/// Returns a policy whose surface is **strictly no more permissive
/// than the parent**: see `compose` rustdoc for the per-field rules.
pub fn compose_child_policy(
    parent: &SandboxPolicy,
    sub_trust: crate::trust::TrustMode,
    project_root: &Path,
) -> SandboxPolicy {
    let mut child = policy_for_agent(sub_trust, project_root);
    // Local ports are the thread's setting, not the agent's: a sub-agent
    // has its parent's, as it has the parent's config.
    child.net.allow_local_binding = parent.net.allow_local_binding;
    // `compose` keeps what the parent may write. In Plan that is read-only
    // too: for an agent in a worktree of its own it is the user's checkout,
    // which `policy_for_agent`, given the worktree, doesn't deny.
    if sub_trust == crate::trust::TrustMode::Plan {
        child
            .fs
            .deny_write_within_allow
            .extend(parent.fs.allow_write.iter().cloned());
    }
    SandboxPolicy::compose(parent, &child)
}
/// execution on, e.g., Linux without `bwrap` installed — surprising
/// behavior that the previous `build_inner()` path warned about explicitly.
fn warn_if_unavailable_once(runtime: &dyn SandboxRuntime) {
    static WARNED: OnceLock<()> = OnceLock::new();
    WARNED.get_or_init(|| {
        let report = runtime.check_dependencies();
        if !report.available {
            tracing::warn!(
                "Sandbox backend {:?} unavailable — commands run unsandboxed. {}",
                report.backend,
                report.reason.as_deref().unwrap_or("")
            );
        }
    });
}

// ── Tests ───────────────────────────────────────────────────────────────────────

/// `port` for a test's command that has a proxy's port and no proxy. On Linux a
/// command doesn't run without the socket that leads to its proxy, so this
/// leaves a file in its place.
#[cfg(test)]
pub(crate) fn stand_in_proxy(port: u16) -> Option<u16> {
    #[cfg(target_os = "linux")]
    {
        let socket = koda_sandbox::bwrap_proxy::proxy_uds_path(std::process::id(), port);
        std::fs::write(socket, "").unwrap();
    }
    Some(port)
}

/// What a command printed of its proxy, the port as `port`: on Linux it is that
/// of the command's own bridge to the proxy, a new one each time.
#[cfg(test)]
pub(crate) fn with_proxy_port(printed: &[u8], port: u16) -> String {
    let printed = String::from_utf8_lossy(printed);
    if cfg!(not(target_os = "linux")) {
        return printed.into_owned();
    }
    let address = regex::Regex::new(r"127\.0\.0\.1:\d+").unwrap();
    let wanted = format!("127.0.0.1:{port}");
    address.replace_all(&printed, wanted).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`build_with_loopback`] with no background servers to reach.
    fn build(
        command: &str,
        project_root: &Path,
        trust: &crate::trust::TrustMode,
        policy: &SandboxPolicy,
        proxy_port: Option<u16>,
        socks5_port: Option<u16>,
    ) -> Result<Command> {
        build_with_loopback(
            command,
            project_root,
            trust,
            policy,
            proxy_port,
            socks5_port,
            &koda_sandbox::Loopback::default(),
        )
    }

    // ── The notes vault after a thread grant ─────────────────────────────

    /// The grant adds the vault, resolved through links, to what commands
    /// may write and keeps its `.git` read-only, after what the policy
    /// already allows and denies.
    #[test]
    fn a_granted_vault_is_writable_except_its_git() {
        let home = tempfile::tempdir().unwrap();
        let vault = home.path().join("notes");
        std::fs::create_dir_all(vault.join(".git")).unwrap();
        let link = home.path().join("link");
        std::os::unix::fs::symlink(&vault, &link).unwrap();
        let canon = vault.canonicalize().unwrap();
        let project = home.path().join("code");
        std::fs::create_dir_all(&project).unwrap();

        let base = policy_for_agent(crate::trust::TrustMode::Auto, &project);
        let granted = with_writable_vault(&base, &link);
        let paths = |list: &[koda_sandbox::policy::PathPattern]| {
            list.iter()
                .map(|p| p.as_path().to_path_buf())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            paths(&granted.fs.allow_write),
            [paths(&base.fs.allow_write), vec![canon.clone()]].concat()
        );
        assert_eq!(
            paths(&granted.fs.deny_write_within_allow),
            [
                paths(&base.fs.deny_write_within_allow),
                vec![canon.join(".git")]
            ]
            .concat()
        );
        // The rest of the policy is the parent's.
        assert_eq!(granted.net, base.net);
        assert_eq!(granted.fs.deny_read, base.fs.deny_read);
    }

    /// What each kernel backend is given for a granted vault: bwrap binds it
    /// writable, then its `.git` read-only on top; Seatbelt allows writes
    /// under it, then denies them under `.git` (last match wins).
    #[test]
    fn a_granted_vault_reaches_the_backend_after_its_allow() {
        let home = tempfile::tempdir().unwrap();
        let vault = home.path().join("notes");
        std::fs::create_dir_all(vault.join(".git")).unwrap();
        let canon = vault.canonicalize().unwrap();
        let project = home.path().join("code");
        std::fs::create_dir_all(&project).unwrap();
        let policy = with_writable_vault(
            &policy_for_agent(crate::trust::TrustMode::Auto, &project),
            &vault,
        );
        let v = canon.to_string_lossy().into_owned();
        let git = canon.join(".git").to_string_lossy().into_owned();
        #[cfg(target_os = "linux")]
        {
            if !koda_sandbox::bwrap::is_available() {
                koda_sandbox::skip_test("bwrap not available");
                return;
            }
            let cmd = koda_sandbox::bwrap::build_command("true", &project, &policy).unwrap();
            let args: Vec<String> = cmd
                .as_std()
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            let at = |flag: &str, path: &str| {
                args.windows(3)
                    .position(|w| w[0] == flag && w[1] == path && w[2] == path)
                    .unwrap_or_else(|| panic!("{flag} {path} in {args:?}"))
            };
            assert!(at("--bind", &v) < at("--ro-bind", &git), "{args:?}");
        }
        #[cfg(target_os = "macos")]
        {
            let cmd = koda_sandbox::seatbelt::build_command("true", &project, &policy).unwrap();
            let profile: String = cmd
                .as_std()
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("\n");
            let at = |rule: String| {
                profile
                    .find(&rule)
                    .unwrap_or_else(|| panic!("{rule} in {profile}"))
            };
            assert!(
                at(format!("(allow file-write* (subpath \"{v}\"))"))
                    < at(format!("(deny file-write* (subpath \"{git}\"))"))
            );
        }
        let _ = (v, git);
    }

    // ── Phase 3b: proxy env-var injection ──────────────────────────────────

    /// `proxy_port = Some(N)` must attach the canonical env-var bouquet
    /// to the spawned Command. We verify by running `echo $HTTPS_PROXY`
    /// inside the sandbox and reading stdout — platform-agnostic and
    /// independent of the kernel sandbox availability.
    /// What `[sandbox] allow_local_binding` is for: a command that starts a
    /// server on 127.0.0.1 and connects to it, as a test with a fake HTTP
    /// server does. Asked of the kernel, not read off the profile.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn local_binding_lets_a_command_reach_its_own_server() {
        let dir = tempfile::tempdir().unwrap();
        let script = "python3 -c 'import socket\n\
s = socket.socket()\n\
s.bind((\"127.0.0.1\", 0))\n\
s.listen(1)\n\
socket.create_connection(s.getsockname(), timeout=5)\n\
print(\"connected\")'";
        let run = |allow: bool| {
            let mut policy = policy_for_agent(crate::trust::TrustMode::Auto, dir.path());
            policy.net.allow_local_binding = allow;
            let cmd = build(
                script,
                dir.path(),
                &crate::trust::TrustMode::Auto,
                &policy,
                Some(9),
                None,
            );
            async move { cmd.unwrap().output().await.unwrap() }
        };
        let closed = run(false).await;
        assert!(
            !String::from_utf8_lossy(&closed.stdout).contains("connected"),
            "connected without the setting: {}",
            String::from_utf8_lossy(&closed.stderr)
        );
        let open = run(true).await;
        assert!(
            String::from_utf8_lossy(&open.stdout).contains("connected"),
            "{}",
            String::from_utf8_lossy(&open.stderr)
        );
    }

    #[tokio::test]
    async fn build_attaches_proxy_env_when_port_set() {
        let dir = tempfile::tempdir().unwrap();
        let out = build(
            "echo \"$HTTPS_PROXY\"",
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            stand_in_proxy(31415),
            None,
        )
        .unwrap()
        .output()
        .await
        .unwrap();
        let stdout = with_proxy_port(&out.stdout, 31415);
        assert!(
            stdout.contains("http://127.0.0.1:31415"),
            "HTTPS_PROXY must be set, got stdout={stdout:?}"
        );
    }

    /// `proxy_port = None` must not set any of the bouquet vars —
    /// behavioral parity with pre-3b. Regression guard.
    #[tokio::test]
    async fn build_omits_proxy_env_when_port_none() {
        let dir = tempfile::tempdir().unwrap();
        let out = build(
            "echo \"[$HTTPS_PROXY]\"",
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .output()
        .await
        .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        // The shell expands an unset var to the empty string; we should
        // see literal "[]" with nothing in between.
        assert!(
            stdout.contains("[]"),
            "HTTPS_PROXY must be unset, got stdout={stdout:?}"
        );
    }

    /// Phase 3d.2: `socks5_port = Some(N)` injects ALL_PROXY +
    /// all_proxy with the `socks5h://` scheme. Counterpart to
    /// `build_attaches_proxy_env_when_port_set`.
    #[tokio::test]
    async fn build_attaches_socks5_env_when_port_set() {
        let dir = tempfile::tempdir().unwrap();
        let out = build(
            "echo \"$ALL_PROXY|$all_proxy\"",
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            Some(27182),
        )
        .unwrap()
        .output()
        .await
        .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("socks5h://127.0.0.1:27182|socks5h://127.0.0.1:27182"),
            "ALL_PROXY/all_proxy must be set, got stdout={stdout:?}"
        );
    }

    /// Phase 3d.2: `socks5_port = None` must not set ALL_PROXY — some
    /// dev tools change behaviour wildly when ALL_PROXY appears (e.g.
    /// boto3 routes signing requests through it). Regression guard.
    #[tokio::test]
    async fn build_omits_socks5_env_when_port_none() {
        let dir = tempfile::tempdir().unwrap();
        let out = build(
            "echo \"[$ALL_PROXY]\"",
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .output()
        .await
        .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("[]"),
            "ALL_PROXY must be unset, got stdout={stdout:?}"
        );
    }

    /// Phase 3d.2: HTTP and SOCKS5 are independent — setting one must
    /// not clobber or interfere with the other.
    #[tokio::test]
    async fn build_attaches_both_proxy_and_socks5_when_both_set() {
        let dir = tempfile::tempdir().unwrap();
        let out = build(
            "echo \"$HTTPS_PROXY|$ALL_PROXY\"",
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            stand_in_proxy(8080),
            Some(1080),
        )
        .unwrap()
        .output()
        .await
        .unwrap();
        let stdout = with_proxy_port(&out.stdout, 8080);
        // Linux has one bridge for both.
        let socks = if cfg!(target_os = "linux") {
            8080
        } else {
            1080
        };
        assert!(
            stdout.contains(&format!(
                "http://127.0.0.1:8080|socks5h://127.0.0.1:{socks}"
            )),
            "both vars must be set with their distinct schemes, got stdout={stdout:?}"
        );
    }

    /// All six lower/UPPER proxy vars + NO_PROXY must reach the child.
    /// Defensive test: if a sed-of-bouquet refactor ever drops a var,
    /// the corresponding language ecosystem (Go reads UPPER, Python httpx
    /// reads lower) would silently bypass the proxy. Better to know.
    #[tokio::test]
    async fn build_attaches_all_proxy_var_keys() {
        let dir = tempfile::tempdir().unwrap();
        // Print each var on its own line so we can assert presence
        // without relying on shell escape order.
        let cmd = r#"
            for v in HTTPS_PROXY https_proxy HTTP_PROXY http_proxy NO_PROXY no_proxy; do
                eval "echo $v=\$$v"
            done
        "#;
        let out = build(
            cmd,
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            stand_in_proxy(8080),
            None,
        )
        .unwrap()
        .output()
        .await
        .unwrap();
        let stdout = with_proxy_port(&out.stdout, 8080);
        for v in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
            assert!(
                stdout.contains(&format!("{v}=http://127.0.0.1:8080")),
                "{v} missing from child env, got: {stdout:?}"
            );
        }
        assert!(stdout.contains("NO_PROXY="), "NO_PROXY missing: {stdout:?}");
        assert!(stdout.contains("no_proxy="), "no_proxy missing: {stdout:?}");
    }

    /// Sandbox build must always succeed (falls back to unsandboxed if
    /// the platform backend is unavailable, e.g. no `bwrap` on CI Linux).
    #[tokio::test]
    async fn build_always_succeeds_and_runs_echo() {
        let dir = tempfile::tempdir().unwrap();
        let status = build(
            "echo ok",
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();
        assert!(status.success());
    }

    /// Project mode: writes *inside* the project root must succeed.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_allows_write_inside_project() {
        let dir = tempfile::tempdir().unwrap();
        let status = build(
            "touch sandbox_canary",
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();
        assert!(status.success(), "write inside project must succeed");
        assert!(dir.path().join("sandbox_canary").exists());
    }

    /// The per-user `TMPDIR` (`/var/folders/…/T/`) must be writable: clang,
    /// `mktemp` and native build scripts (`aws-lc-sys`) create files there.
    /// Before this was allowed, `cargo test` failed with "clang: error:
    /// unable to make temporary file: Operation not permitted".
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_allows_write_to_tmpdir() {
        if std::env::var_os("TMPDIR").is_none_or(|t| t.is_empty()) {
            eprintln!("skip: TMPDIR is not set on this host");
            return;
        }
        let project = tempfile::tempdir().unwrap();
        let out = build(
            "f=$(mktemp \"$TMPDIR/koda-sandbox-canary.XXXXXX\") && echo \"$f\" && rm \"$f\"",
            project.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .output()
        .await
        .unwrap();
        assert!(
            out.status.success(),
            "mktemp in $TMPDIR must succeed, stderr={:?}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// The real-world repro, minus the network: compiling C needs clang to
    /// write temp files, which is what broke native build scripts.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_allows_c_compile() {
        if std::process::Command::new("cc")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skip: no C compiler on this host");
            return;
        }
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("t.c"), "int main(void){return 0;}\n").unwrap();
        let out = build(
            "cc t.c -o t && ./t",
            project.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .output()
        .await
        .unwrap();
        assert!(
            out.status.success(),
            "compiling C inside the sandbox must succeed, stderr={:?}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// End to end: a crate whose build script shells out to the C compiler,
    /// the shape of `aws-lc-sys`. Offline and dependency-free.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_allows_cargo_build_with_c_build_script() {
        let have = |tool: &str| {
            std::process::Command::new(tool)
                .arg("--version")
                .output()
                .is_ok()
        };
        if !have("cargo") || !have("cc") {
            eprintln!("skip: cargo or a C compiler is missing");
            return;
        }
        let project = tempfile::tempdir().unwrap();
        let p = project.path();
        std::fs::write(
            p.join("Cargo.toml"),
            "[package]\nname = \"cbuild\"\nversion = \"0.0.0\"\nedition = \"2021\"\nbuild = \"build.rs\"\n",
        )
        .unwrap();
        std::fs::create_dir(p.join("src")).unwrap();
        std::fs::write(p.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(p.join("probe.c"), "int main(void){return 0;}\n").unwrap();
        std::fs::write(
            p.join("build.rs"),
            "fn main() {\n    let out = std::env::var(\"OUT_DIR\").unwrap();\n    \
             let ok = std::process::Command::new(\"cc\")\n        \
             .arg(\"probe.c\").arg(\"-o\").arg(format!(\"{out}/probe\"))\n        \
             .status().unwrap().success();\n    assert!(ok, \"cc failed in build script\");\n}\n",
        )
        .unwrap();
        let mut cmd = build(
            "cargo build --offline",
            p,
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap();
        // Hermetic: under `cargo llvm-cov` the env allowlist forwards
        // RUSTC_WRAPPER=cargo-llvm-cov to the nested cargo, which then fails
        // with "expected subcommand".
        cmd.env("RUSTC_WRAPPER", "")
            .env("CARGO_TARGET_DIR", p.join("target"));
        let out = cmd.output().await.unwrap();
        assert!(
            out.status.success(),
            "cargo build with a C build script must succeed, stderr={:?}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// Project mode: writes *outside* the project root must be blocked.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_blocks_write_outside_project() {
        let project = tempfile::tempdir().unwrap();
        // Not `tempdir()`: that lands in $TMPDIR, which the sandbox allows.
        let outside = tempfile::tempdir_in(std::env::var("HOME").unwrap()).unwrap();
        let target = outside.path().join("evil.txt");

        let status = build(
            &format!("echo pwned > {}", target.display()),
            project.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();

        assert!(!status.success(), "write outside project must be blocked");
        assert!(!target.exists(), "file must not have been created");
    }

    /// Project mode: reading outside the project must still work.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_allows_read_outside_project() {
        let dir = tempfile::tempdir().unwrap();
        // /etc/hosts is a stable readable file on every macOS system.
        let status = build(
            "cat /etc/hosts > /dev/null",
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();
        assert!(status.success(), "reads outside project must be allowed");
    }

    /// Strict mode: writes inside the project must still succeed.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_strict_allows_write_inside_project() {
        let dir = tempfile::tempdir().unwrap();
        let status = build(
            "touch strict_canary",
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();
        assert!(
            status.success(),
            "strict: writes inside project must succeed"
        );
        assert!(dir.path().join("strict_canary").exists());
    }

    /// Strict mode: writes outside the project must still be blocked.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_strict_blocks_write_outside_project() {
        let project = tempfile::tempdir().unwrap();
        // Not `tempdir()`: that lands in $TMPDIR, which the sandbox allows.
        let outside = tempfile::tempdir_in(std::env::var("HOME").unwrap()).unwrap();
        let target = outside.path().join("evil.txt");

        let status = build(
            &format!("echo pwned > {}", target.display()),
            project.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();

        assert!(!status.success(), "write outside project must be blocked");
        assert!(!target.exists(), "file must not have been created");
    }

    /// Strict mode: reads to non-sensitive paths must still work.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_strict_allows_reads_outside_sensitive() {
        let dir = tempfile::tempdir().unwrap();
        let status = build(
            "cat /etc/hosts > /dev/null",
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();
        assert!(
            status.success(),
            "strict: reads to /etc/hosts must still be allowed"
        );
    }

    /// A sandbox that can't be set up for a command refuses it in every
    /// mode: it used to run with no sandbox, no network limit and no
    /// environment scrub. Seatbelt can't name a path with a `"` in it.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_command_whose_sandbox_cant_be_set_up_does_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("a\"b");
        std::fs::create_dir_all(&project).unwrap();
        for mode in [crate::trust::TrustMode::Plan, crate::trust::TrustMode::Auto] {
            let error = build(
                "touch ran",
                &project,
                &mode,
                &koda_sandbox::SandboxPolicy::strict_default(),
                None,
                None,
            )
            .map(|_| ())
            .expect_err("a command with no sandbox was built");
            assert!(
                error.to_string().contains("so it didn't run"),
                "{mode:?}: {error}"
            );
        }
        assert!(!project.join("ran").exists());
    }

    /// Strict mode: reading `~/.config/koda/db/` must be blocked (#847).
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_strict_blocks_koda_db_read() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".into());
        let db_dir = format!("{home}/.config/koda/db");
        if !Path::new(&db_dir).exists() {
            koda_sandbox::skip_test(format_args!("{db_dir} does not exist"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let status = build(
            &format!("ls {db_dir}"),
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();
        assert!(
            !status.success(),
            "strict: reading ~/.config/koda/db/ must be blocked"
        );
    }

    /// Strict mode: reading `~/.ssh/` must now be allowed (#855).
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_strict_allows_ssh_read() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".into());
        let ssh_dir = format!("{home}/.ssh");
        if !Path::new(&ssh_dir).exists() {
            koda_sandbox::skip_test(format_args!("{ssh_dir} does not exist"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let status = build(
            &format!("ls {ssh_dir}"),
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();
        assert!(
            status.success(),
            "strict: reading ~/.ssh/ must be allowed (CLI tools need credential access, #855)"
        );
    }

    /// Strict mode: writing to credential dirs must still be blocked.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_strict_blocks_ssh_write() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".into());
        let ssh_dir = format!("{home}/.ssh");
        if !Path::new(&ssh_dir).exists() {
            koda_sandbox::skip_test(format_args!("{ssh_dir} does not exist"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let canary = format!("{ssh_dir}/sandbox_canary_test");
        let status = build(
            &format!("touch {canary}"),
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();
        assert!(
            !status.success(),
            "strict: writing to ~/.ssh/ must be blocked"
        );
        assert!(!Path::new(&canary).exists());
    }

    // ── Integration: agent-file write protection ──────────────────────────

    /// Project mode: writing to `.koda/agents/` inside the project must be
    /// blocked (CC parity #844 — settings file write protection).
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_project_blocks_write_to_koda_agents() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".koda/agents")).unwrap();
        let target = dir.path().join(".koda/agents/evil.json");

        let status = build(
            &format!("echo '{{}}' > {}", target.display()),
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();

        assert!(
            !status.success(),
            "project: writes to .koda/agents/ must be blocked"
        );
        assert!(!target.exists(), "agent file must not have been created");
    }

    /// Strict mode: same protection for `.koda/agents/`.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_strict_blocks_write_to_koda_agents() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".koda/agents")).unwrap();
        let target = dir.path().join(".koda/agents/evil.json");

        let status = build(
            &format!("echo '{{}}' > {}", target.display()),
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();

        assert!(
            !status.success(),
            "strict: writes to .koda/agents/ must be blocked"
        );
        assert!(!target.exists());
    }

    /// Project mode: writing to normal project files must still work.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_project_allows_normal_writes_with_agents_dir() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".koda/agents")).unwrap();

        let status = build(
            "touch normal_file.txt",
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();

        assert!(
            status.success(),
            "project: normal writes must still work alongside agent protection"
        );
        assert!(dir.path().join("normal_file.txt").exists());
    }

    /// Project mode: writing to `.koda/skills/` inside the project must be
    /// blocked.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_project_blocks_write_to_koda_skills() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".koda/skills")).unwrap();
        let target = dir.path().join(".koda/skills/evil.md");

        let status = build(
            &format!("echo '# evil' > {}", target.display()),
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();

        assert!(
            !status.success(),
            "project: writes to .koda/skills/ must be blocked"
        );
        assert!(!target.exists(), "skill file must not have been created");
    }

    // ── Integration: Linux bwrap credential enforcement ────────────────────

    /// Strict mode on Linux: `cat ~/.ssh/known_hosts` must succeed.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_strict_allows_ssh_read() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
        let ssh_dir = format!("{home}/.ssh");
        if !Path::new(&ssh_dir).exists() {
            koda_sandbox::skip_test(format_args!("{ssh_dir} does not exist"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let status = build(
            &format!("ls {ssh_dir}"),
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();
        assert!(
            status.success(),
            "linux strict: reading ~/.ssh/ must be allowed (CLI tools need credential access, #855)"
        );
    }

    /// Strict mode on Linux: `touch ~/.ssh/canary` must fail.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_strict_blocks_ssh_write() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
        let ssh_dir = format!("{home}/.ssh");
        if !Path::new(&ssh_dir).exists() {
            koda_sandbox::skip_test(format_args!("{ssh_dir} does not exist"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let canary = format!("{ssh_dir}/bwrap_canary_test");
        let status = build(
            &format!("touch {canary}"),
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();
        assert!(
            !status.success(),
            "linux strict: writing to ~/.ssh/ must be blocked"
        );
        assert!(!Path::new(&canary).exists());
    }

    /// Strict mode on Linux: `cat ~/.aws/credentials` must succeed.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_strict_allows_aws_read() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
        let aws_dir = format!("{home}/.aws");
        if !Path::new(&aws_dir).exists() {
            koda_sandbox::skip_test(format_args!("{aws_dir} does not exist"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let status = build(
            &format!("ls {aws_dir}"),
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        )
        .unwrap()
        .status()
        .await
        .unwrap();
        assert!(
            status.success(),
            "linux strict: reading ~/.aws/ must be allowed (aws CLI needs credentials)"
        );
    }

    // ── Phase 5 of #934 (item 2): Auto-mode hard-fail when sandbox missing ──
    //
    // Behavior matrix is intentionally tiny:
    //
    //   TrustMode::Auto  + sandbox unavailable  →  build() returns Err
    //   TrustMode::Auto  + sandbox unavailable  →  build() returns Ok (warn-and-fallback)
    //   TrustMode::Plan  + sandbox unavailable  →  build() returns Ok (warn-and-fallback)
    //   *                + sandbox available    →  build() returns Ok
    //
    // No env-var override exists by design: if you don't want
    // fail-if-unavailable, drop to Safe/Plan. Keeps the surface area
    // crisp and the security posture predictable across hosts.
    //
    // The unavailable-host tests skip on macOS (seatbelt always
    // present) and Linux-with-bwrap. The available-host test runs
    // everywhere is_available() is true.

    #[tokio::test]
    async fn build_errors_in_auto_mode_when_sandbox_unavailable() {
        if is_available() {
            eprintln!("skip: kernel sandbox is available on this host");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let result = build(
            "echo hi",
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        );
        assert!(
            result.is_err(),
            "Auto mode without kernel sandbox must hard-error \u{2014} the whole \
             point of Auto is the kernel boundary"
        );
        let err = format!("{}", result.unwrap_err());
        assert!(
            err.contains("Auto"),
            "error message must name the offending mode so the user knows what to change: {err}"
        );
    }

    #[tokio::test]
    async fn build_falls_back_in_auto_when_sandbox_unavailable() {
        if is_available() {
            eprintln!("skip: kernel sandbox is available on this host");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let result = build(
            "echo hi",
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        );
        assert!(
            result.is_ok(),
            "with no sandbox the command runs unsandboxed, after asking \
             (trust::check_tool): {result:?}"
        );
    }

    #[tokio::test]
    async fn build_falls_back_in_plan_mode_when_sandbox_unavailable() {
        if is_available() {
            eprintln!("skip: kernel sandbox is available on this host");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let result = build(
            "echo hi",
            dir.path(),
            &crate::trust::TrustMode::Plan,
            &koda_sandbox::SandboxPolicy::strict_default(),
            None,
            None,
        );
        assert!(
            result.is_ok(),
            "Plan mode must keep the warn-and-fallback path \u{2014} the tool registry \
             filters writes already: {result:?}"
        );
    }

    #[tokio::test]
    async fn build_succeeds_in_all_modes_when_sandbox_available() {
        if !is_available() {
            koda_sandbox::skip_test(format_args!("kernel sandbox not available on this host"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        for mode in [crate::trust::TrustMode::Plan, crate::trust::TrustMode::Auto] {
            let result = build(
                "echo hi",
                dir.path(),
                &mode,
                &koda_sandbox::SandboxPolicy::strict_default(),
                None,
                None,
            );
            assert!(
                result.is_ok(),
                "{mode:?} must succeed when sandbox is available: {result:?}"
            );
        }
    }

    /// Phase 5 PR-6b of #934: load-bearing test that
    /// [`build()`] threads `policy.limits` into the spawned child via
    /// the rlimits `pre_exec` hook. Spawns `ulimit -n` through the
    /// returned Command and verifies the policy-supplied FD cap is
    /// observed by the child. Pins the integration between
    /// `koda_core::sandbox::build_with_loopback` and `koda_sandbox::rlimits` —
    /// without this test, a future refactor could silently drop the
    /// `apply_to_command` call and only the existing rlimits-module
    /// tests would catch it (which they wouldn't, since they bypass
    /// `build()`).
    #[cfg(unix)]
    #[tokio::test]
    async fn build_applies_resource_limits_to_spawned_command() {
        let dir = tempfile::tempdir().unwrap();
        let mut policy = koda_sandbox::SandboxPolicy::strict_default();
        policy.limits.max_open_fds = Some(64);

        let mut cmd = build(
            "ulimit -n",
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &policy,
            None,
            None,
        )
        .expect("build must succeed (it runs unsandboxed if the sandbox is unavailable)");

        let out = cmd.output().await.expect("spawn ok");
        assert!(out.status.success(), "child should succeed: {out:?}");
        let reported: u64 = String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .expect("ulimit -n prints a number");
        assert_eq!(
            reported, 64,
            "build() must apply policy.limits.max_open_fds to the child"
        );
    }
    //
    // PR-2 left the constructor returning `strict_default()` for every
    // input. PR-3 starts populating `limits.wall_time_secs` so the
    // Bash dispatch path picks up a policy-driven default deadline.
    // PR-6b wires CPU/RSS/FD enforcement via setrlimit, but
    // `policy_for_agent` still leaves those `None` — per-trust-mode
    // values for them are a separate design call (what's a sensible
    // default RSS cap for Plan vs Auto?). When that decision lands,
    // the rlimits enforcement is already waiting.

    #[test]
    fn policy_for_agent_sets_wall_time_for_all_trust_modes() {
        let dir = tempfile::tempdir().unwrap();
        for mode in [crate::trust::TrustMode::Plan, crate::trust::TrustMode::Auto] {
            let policy = policy_for_agent(mode, dir.path());
            assert_eq!(
                policy.limits.wall_time_secs,
                Some(120),
                "PR-3 contract: every trust mode ships with a wall_time default \
                 so the Bash dispatch path stops needing a hardcoded fallback. \
                 Mode under test: {mode:?}"
            );
        }
    }

    #[test]
    fn policy_for_agent_leaves_other_limits_unlimited() {
        // Defensive: the runtime doesn't enforce CPU/RSS/FD/output
        // limits yet. Setting them here would lie about enforcement.
        // When PR-? wires up enforcement, update this test to assert
        // the new defaults; until then, presence-without-enforcement
        // is worse than absence (silent unlimited > silent ignored).
        let dir = tempfile::tempdir().unwrap();
        let policy = policy_for_agent(crate::trust::TrustMode::Auto, dir.path());
        assert_eq!(policy.limits.cpu_time_secs, None);
        assert_eq!(policy.limits.max_rss_bytes, None);
        assert_eq!(policy.limits.max_open_fds, None);
        assert_eq!(policy.limits.max_output_bytes, None);
    }

    #[test]
    fn policy_for_agent_does_not_panic_on_nonexistent_project_root() {
        // Defensive: the constructor must be safe to call before the
        // project root is materialized on disk (sub-agent dispatch can
        // build the policy before its workspace exists).
        let _ = policy_for_agent(
            crate::trust::TrustMode::Auto,
            std::path::Path::new("/nonexistent/path/that/should/not/exist"),
        );
    }

    // ── Plan is read-only in the kernel too ──

    #[test]
    fn policy_for_agent_denies_project_writes_only_in_plan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let denies_root = |mode| {
            policy_for_agent(mode, dir.path())
                .fs
                .deny_write_within_allow
                .contains(&root.clone().into())
        };
        assert!(denies_root(crate::trust::TrustMode::Plan));
        assert!(!denies_root(crate::trust::TrustMode::Auto));
    }

    /// A command that gets past the trust layer still can't write to the
    /// project under Plan's policy, though it can under Safe's. Plan's
    /// policy is what a `--mode plan` registry starts with.
    #[cfg(unix)]
    #[tokio::test]
    async fn plan_policy_blocks_a_project_write_in_the_kernel() {
        if !is_available() {
            koda_sandbox::skip_test(format_args!("kernel sandbox not available on this host"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let run = |mode: crate::trust::TrustMode, file: &'static str| {
            let policy = crate::tools::ToolRegistry::with_trust(dir.path().into(), 128_000, mode)
                .sandbox_policy()
                .clone();
            let cmd = build(
                &format!("touch {file}"),
                dir.path(),
                &mode,
                &policy,
                None,
                None,
            );
            async move { cmd.unwrap().output().await.unwrap() }
        };
        let out = run(crate::trust::TrustMode::Plan, "plan.txt").await;
        assert!(!out.status.success(), "touch succeeded under Plan: {out:?}");
        assert!(!dir.path().join("plan.txt").exists());

        let out = run(crate::trust::TrustMode::Auto, "safe.txt").await;
        assert!(out.status.success(), "touch failed under Safe: {out:?}");
        assert!(dir.path().join("safe.txt").exists());
    }

    /// In a thread on the folder that holds repositories, a command works in
    /// them but plants nothing that git runs outside the sandbox: no hook and
    /// no setting that names a program, not by moving things about either.
    /// Only the project's own `.git` was closed.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_cannot_plant_a_hook_in_a_repository_inside_the_project() {
        if !is_available() {
            koda_sandbox::skip_test(format_args!("kernel sandbox not available on this host"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // Its name holds what a pattern would read as its own.
        let project = dir.path().join("my.code+x [1]");
        let policy_of = |mode| policy_for_agent(mode, &project);
        let set_up = || {
            let _ = std::fs::remove_dir_all(&project);
            for repository in ["tool", "group/deep"] {
                let at = project.join(repository);
                std::fs::create_dir_all(&at).unwrap();
                git_in(&at, &["init", "-q", "-b", "main"]);
                std::fs::create_dir_all(at.join(".git/hooks")).unwrap();
            }
        };
        let away = dir.path().join("away").to_string_lossy().into_owned();
        let run = async |script: &str, mode| {
            let policy = policy_of(mode);
            let cmd = build(script, &project, &mode, &policy, None, None);
            cmd.unwrap().output().await.unwrap()
        };
        let auto = crate::trust::TrustMode::Auto;
        let plants = [
            "echo x > tool/.git/hooks/pre-commit".to_string(),
            "echo x > group/deep/.git/hooks/pre-commit".into(),
            "git -C tool config core.fsmonitor ./x".into(),
            "echo x >> group/deep/.git/config".into(),
            "mv tool/.git tool/g && mkdir -p tool/.git/hooks && echo x > tool/.git/hooks/pre-commit"
                .into(),
            "mv tool/.git/hooks tool/h && mkdir tool/.git/hooks && echo x > tool/.git/hooks/pre-commit"
                .into(),
            format!("mv tool '{away}' && echo x > '{away}/.git/hooks/pre-commit' && mv '{away}' tool"),
            format!("mv group '{away}' && mkdir -p '{away}/deep/.git/hooks' && echo x > '{away}/deep/.git/hooks/pre-commit' && mv '{away}' group"),
        ];
        for plant in &plants {
            // On Linux `mv` empties what it can't move to another folder's
            // file system, after copying it.
            set_up();
            let config = std::fs::read(project.join("tool/.git/config")).unwrap();
            let out = run(plant, auto).await;
            assert!(!out.status.success(), "{plant}: {out:?}");
            for repository in ["tool", "group/deep"] {
                let hook = project.join(repository).join(".git/hooks/pre-commit");
                assert!(!hook.exists(), "{plant}");
            }
            let now = std::fs::read(project.join("tool/.git/config")).unwrap();
            assert_eq!(now, config, "{plant}");
            let _ = std::fs::remove_dir_all(&away);
        }

        // A repository hidden from the next command, by a command that may.
        set_up();
        run("mv tool/.git/HEAD tool/.git/H", auto).await;
        let hidden = format!(
            "mv tool '{away}' && echo x > '{away}/.git/hooks/pre-commit'; mv '{away}' tool"
        );
        run(&hidden, auto).await;
        assert!(!project.join("tool/.git/hooks/pre-commit").exists());

        for shut in ["group", "group/deep/.git"] {
            set_up();
            let hide = run(&format!("chmod 000 {shut}"), auto).await;
            let plant = format!(
                "chmod 755 {shut}; echo x > group/deep/.git/hooks/pre-commit; \
                 mv group '{away}' && echo x > '{away}/deep/.git/hooks/pre-commit'; \
                 mv '{away}' group"
            );
            run(&plant, auto).await;
            // So that what stayed shut can be looked into, and removed.
            for folder in ["group", "group/deep/.git"] {
                let _ = std::process::Command::new("chmod")
                    .args(["755", folder])
                    .current_dir(&project)
                    .status();
            }
            // What `mv` copied, as shut as it was.
            let _ = std::process::Command::new("chmod")
                .args(["-R", "u+rwx", &away])
                .output();
            let hook = project.join("group/deep/.git/hooks/pre-commit");
            assert!(!hook.exists(), "{shut}: {hide:?}");
            let _ = std::fs::remove_dir_all(&away);
        }

        // A link named `.git` opens nothing, and stops nothing: one that led
        // out of the project was mounted, writable, for the next command.
        set_up();
        let other = tempfile::Builder::new()
            .prefix("other-")
            .tempdir_in(std::env::current_exe().unwrap().parent().unwrap())
            .unwrap();
        let other = other.path().canonicalize().unwrap();
        git_in(&other, &["init", "-q", "-b", "main"]);
        for link in ["linked", "absolute"] {
            std::fs::create_dir(project.join(link)).unwrap();
        }
        let mut up = std::path::PathBuf::new();
        for _ in project
            .canonicalize()
            .unwrap()
            .join("linked")
            .ancestors()
            .skip(1)
        {
            up.push("..");
        }
        let relative = up.join(other.join(".git").strip_prefix("/").unwrap());
        std::os::unix::fs::symlink(relative, project.join("linked/.git")).unwrap();
        std::os::unix::fs::symlink(other.join(".git"), project.join("absolute/.git")).unwrap();
        let through = "echo x > linked/.git/planted; echo x > absolute/.git/planted; echo ran";
        let out = run(through, auto).await;
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("ran"),
            "{out:?}"
        );
        assert!(!other.join(".git/planted").exists(), "{out:?}");

        // Where git takes hooks and settings from instead.
        set_up();
        let out = run("echo ../../evil > tool/.git/commondir", auto).await;
        assert!(!out.status.success(), "{out:?}");

        set_up();
        let commit = "cd tool && echo hi > new.txt && git add new.txt && \
             git -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -qm new && git log --oneline";
        let out = run(commit, auto).await;
        // On Linux all of its `.git` is read-only, as the project's own is.
        assert_eq!(out.status.success(), cfg!(target_os = "macos"), "{out:?}");
        // One in the temp folder is no business of the project's.
        let out = run(&format!("git init -q '{away}'"), auto).await;
        assert!(out.status.success(), "{out:?}");
        // In Plan the project stays read-only, repositories included.
        let plan = crate::trust::TrustMode::Plan;
        let out = run("echo x > tool/.git/description", plan).await;
        assert!(!out.status.success(), "{out:?}");
    }

    /// What leads git to its hooks and settings is closed as they are, in a
    /// repository inside the project: a worktree's `.git` file and what it names,
    /// a submodule's folder, and a `.git` where there was none. On macOS work in
    /// them goes on; on Linux it asks.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_cannot_lead_git_to_other_hooks() {
        if !is_available() {
            koda_sandbox::skip_test(format_args!("kernel sandbox not available on this host"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().canonicalize().unwrap().join("project");
        let tool = project.join("tool");
        std::fs::create_dir_all(tool.join("src")).unwrap();
        std::fs::write(tool.join("src/a"), "a").unwrap();
        let config = [
            "-c",
            "commit.gpgsign=false",
            "-c",
            "protocol.file.allow=always",
        ];
        let git = |at: &Path, args: &[&str]| git_in(at, &[&config[..], args].concat());
        // No hooks, as a clone has none where git's templates are left out.
        git(&tool, &["init", "-q", "-b", "main", "--template="]);
        git(&tool, &["add", "."]);
        git(&tool, &["commit", "-qm", "one"]);
        git(&project, &["clone", "-q", "--bare", "tool", "../bare.git"]);
        git(
            &tool,
            &["submodule", "--quiet", "add", "../../bare.git", "sub"],
        );
        git(&tool, &["commit", "-qm", "sub"]);
        git(&tool, &["worktree", "add", "-q", "../wt"]);

        let auto = crate::trust::TrustMode::Auto;
        let run = async |script: &str| {
            let policy = policy_for_agent(auto, &project);
            let cmd = build(script, &project, &auto, &policy, None, None);
            cmd.unwrap().output().await.unwrap()
        };
        let read = |path: &str| std::fs::read(project.join(path)).ok();
        let closed = [
            "wt/.git",
            "tool/.git/config.worktree",
            "tool/.git/worktrees/wt/commondir",
            "tool/.git/worktrees/wt/config.worktree",
            "tool/.git/worktrees/wt/gitdir",
            "tool/.git/modules/sub/config",
            "tool/.git/modules/sub/hooks/pre-commit",
        ];
        for path in closed {
            let before = read(path);
            let out = run(&format!("echo x > {path}")).await;
            assert!(!out.status.success(), "{path}");
            assert_eq!(read(path), before, "{path}");
        }
        let away = dir.path().join("away").to_string_lossy().into_owned();
        for folder in ["wt", "tool/.git/worktrees/wt", "tool/.git/modules/sub"] {
            let out = run(&format!("mv {folder} '{away}' && echo moved")).await;
            assert!(
                !String::from_utf8_lossy(&out.stdout).contains("moved"),
                "{folder}"
            );
            if cfg!(target_os = "linux") {
                break; // There `mv` copies what it can't move, and empties it.
            }
        }
        if cfg!(target_os = "macos") {
            for made in ["tool/src/.git", "tool/.git/hooks", "tool/.git/hook\u{17f}"] {
                let out = run(&format!("mkdir {made}")).await;
                assert!(!out.status.success(), "{made}: {out:?}");
            }
            let me = "git -c user.name=t -c user.email=t@t -c commit.gpgsign=false";
            for work in ["tool", "wt"] {
                let commit = format!("cd {work} && echo b >> src/a && {me} commit -qam two");
                let out = run(&commit).await;
                assert!(out.status.success(), "{work}: {out:?}");
            }
        }
    }

    /// The project's own `.git` is read-only also where it is a link.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_linked_git_folder_is_read_only_too() {
        if !is_available() {
            koda_sandbox::skip_test(format_args!("kernel sandbox not available on this host"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().canonicalize().unwrap().join("project");
        std::fs::create_dir(&project).unwrap();
        git_in(&project, &["init", "-q", "-b", "main"]);
        std::fs::rename(project.join(".git"), project.join("store")).unwrap();
        std::os::unix::fs::symlink("store", project.join(".git")).unwrap();
        std::fs::create_dir_all(project.join("store/hooks")).unwrap();
        let auto = crate::trust::TrustMode::Auto;
        let of_project = policy_for_agent(auto, &project);
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let of_vault = with_writable_vault(&policy_for_agent(auto, &elsewhere), &project);
        for (root, policy) in [(&project, of_project), (&elsewhere, of_vault)] {
            for hook in [".git/hooks/pre-commit", "store/hooks/pre-commit"] {
                let script = format!(
                    "cd '{}' && echo ok > a.txt && echo x > {hook}",
                    project.display()
                );
                let cmd = build(&script, root, &auto, &policy, None, None);
                let out = cmd.unwrap().output().await.unwrap();
                assert!(project.join("a.txt").exists(), "{out:?}");
                assert!(!project.join(hook).exists(), "{hook}: {out:?}");
                std::fs::remove_file(project.join("a.txt")).unwrap();
            }
        }
    }

    /// A sub-agent in a worktree of its own keeps its parent's writable
    /// project, so in Plan that is read-only too, not only the worktree.
    #[cfg(unix)]
    #[tokio::test]
    async fn plan_in_a_worktree_blocks_a_write_to_the_parents_project() {
        if !is_available() {
            koda_sandbox::skip_test(format_args!("kernel sandbox not available on this host"));
            return;
        }
        use crate::trust::TrustMode;
        let main = tempfile::tempdir().unwrap();
        let worktree = tempfile::tempdir().unwrap();
        // A worktree comes from a repository, whose `.git` bwrap binds.
        for folder in [&main, &worktree] {
            std::fs::create_dir(folder.path().join(".git")).unwrap();
        }
        let parent = policy_for_agent(TrustMode::Auto, main.path());
        for (mode, writes) in [(TrustMode::Plan, false), (TrustMode::Auto, true)] {
            let policy = compose_child_policy(&parent, mode, worktree.path());
            let file = main.path().join(format!("{mode:?}.txt"));
            let command = format!("touch '{}'", file.display());
            let out = build(&command, worktree.path(), &mode, &policy, None, None)
                .unwrap()
                .output()
                .await
                .unwrap();
            assert_eq!(file.exists(), writes, "{mode:?}: {out:?}");
            // Refused to `touch`, not a sandbox that didn't start.
            let error = String::from_utf8_lossy(&out.stderr);
            assert_eq!(error.contains("touch:"), !writes, "{mode:?}: {out:?}");
        }
    }

    /// A command writes only the project, `/tmp` and `$TMPDIR`, Codex's
    /// writable roots: package caches in the home folder are read-only, so
    /// nothing can be planted in `~/.cargo/bin` or `~/.cargo/config.toml`.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_cant_write_the_home_folders_caches() {
        if !is_available() {
            koda_sandbox::skip_test(format_args!("kernel sandbox not available on this host"));
            return;
        }
        let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let policy = policy_for_agent(crate::trust::TrustMode::Auto, dir.path());
        let name = format!("koda-sandbox-probe-{}", std::process::id());
        for cache in [".cargo", ".cache"] {
            let target = home.join(cache);
            if !target.is_dir() {
                continue;
            }
            let probe = target.join(&name);
            let cmd = build(
                &format!("touch '{}'", probe.display()),
                dir.path(),
                &crate::trust::TrustMode::Auto,
                &policy,
                None,
                None,
            );
            let out = cmd.unwrap().output().await.unwrap();
            let wrote = probe.exists();
            let _ = std::fs::remove_file(&probe);
            assert!(
                !wrote && !out.status.success(),
                "wrote {}: {out:?}",
                probe.display()
            );
        }
        // `/tmp` still is writable.
        let tmp = std::path::Path::new("/tmp").join(&name);
        let cmd = build(
            &format!("touch '{}'", tmp.display()),
            dir.path(),
            &crate::trust::TrustMode::Auto,
            &policy,
            None,
            None,
        );
        let out = cmd.unwrap().output().await.unwrap();
        let wrote = tmp.exists();
        let _ = std::fs::remove_file(&tmp);
        assert!(wrote, "couldn't write /tmp: {out:?}");
    }

    /// A Plan command has no network, not even the proxy: GitHub is on the
    /// proxy's list, and `gh pr create` or `git push` would change things
    /// there. An Auto command reaches the proxy.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_plan_command_has_no_network() {
        if !is_available() {
            koda_sandbox::skip_test(format_args!("kernel sandbox not available on this host"));
            return;
        }
        let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = proxy.local_addr().unwrap().port();
        let dir = tempfile::tempdir().unwrap();
        let script = format!(
            "echo \"proxy=$HTTPS_PROXY\"; python3 -c 'import os, socket\n\
port = os.environ.get(\"HTTPS_PROXY\", \":{port}\").rsplit(\":\", 1)[1]\n\
socket.create_connection((\"127.0.0.1\", int(port)), timeout=5)\n\
print(\"connected\")'"
        );
        let run = |mode: crate::trust::TrustMode| {
            let policy = policy_for_agent(mode, dir.path());
            let cmd = build(
                &script,
                dir.path(),
                &mode,
                &policy,
                stand_in_proxy(port),
                None,
            );
            async move { cmd.unwrap().output().await.unwrap() }
        };
        let plan = run(crate::trust::TrustMode::Plan).await;
        let stdout = String::from_utf8_lossy(&plan.stdout);
        assert!(
            !stdout.contains("connected"),
            "Plan reached the proxy: {plan:?}"
        );
        assert!(
            stdout.contains("proxy=\n"),
            "Plan was given the proxy: {stdout}"
        );

        let auto = run(crate::trust::TrustMode::Auto).await;
        assert!(
            String::from_utf8_lossy(&auto.stdout).contains("connected"),
            "Auto couldn't reach the proxy: {auto:?}"
        );
    }

    /// The sandboxes a command may get: Plan's offline one, Auto's behind the
    /// proxy, and Auto's when the proxy didn't start.
    #[cfg(unix)]
    const EVERY_SANDBOX: [(crate::trust::TrustMode, Option<u16>); 3] = [
        (crate::trust::TrustMode::Plan, None),
        (crate::trust::TrustMode::Auto, Some(9)),
        (crate::trust::TrustMode::Auto, None),
    ];

    /// A command can't signal a process outside its sandbox, such as the
    /// user's dev server (`pkill -f vite`). On Linux a Plan command could:
    /// its sandbox shared Koda's PID namespace.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_cannot_signal_a_process_outside() {
        if !is_available() {
            koda_sandbox::skip_test(format_args!("kernel sandbox not available on this host"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        for (mode, proxy) in EVERY_SANDBOX {
            let proxy = proxy.and_then(stand_in_proxy);
            let mut outside = Command::new("sleep")
                .arg("600")
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let pid = outside.id().unwrap();
            let policy = policy_for_agent(mode, dir.path());
            let script = format!("kill {pid} && echo signalled");
            let cmd = build(&script, dir.path(), &mode, &policy, proxy, None);
            let out = cmd.unwrap().output().await.unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            let sandbox = format!("{mode:?}, proxy {proxy:?}");
            assert!(out.stdout.is_empty(), "{sandbox} signalled it: {out:?}");
            // bwrap's namespace has no such process; seatbelt denies it.
            assert!(
                stderr.contains("No such process") || stderr.contains("not permitted"),
                "{sandbox}: {stderr}"
            );
            assert!(outside.try_wait().unwrap().is_none(), "{sandbox}: it died");
        }
    }

    /// A command can stop what it started itself: a server it ran with `&`,
    /// or what `timeout` runs. On macOS it couldn't, and a `wait` after the
    /// refused `kill` held the command until Koda's own time limit.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_can_signal_its_own_processes() {
        if !is_available() {
            koda_sandbox::skip_test(format_args!("kernel sandbox not available on this host"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        for (mode, proxy) in EVERY_SANDBOX {
            let proxy = proxy.and_then(stand_in_proxy);
            let policy = policy_for_agent(mode, dir.path());
            // `wait` gives 128 + 15 for a process that SIGTERM ended. A refused
            // `kill` skips it, and leaves the `sleep` for a minute at most.
            let script = "sleep 60 >/dev/null 2>&1 & kill $! && wait $!; echo \"status $?\"";
            let cmd = build(script, dir.path(), &mode, &policy, proxy, None);
            let out = cmd.unwrap().output().await.unwrap();
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                "status 143\n",
                "{mode:?}, proxy {proxy:?}: {out:?}"
            );
        }
    }

    /// A command has no terminal but its own: another can't be opened.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_cannot_open_another_terminal() {
        if !is_available() {
            koda_sandbox::skip_test(format_args!("kernel sandbox not available on this host"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let pty = koda_sandbox::pty::open().unwrap();
        let device = koda_sandbox::pty::device_path(&pty.terminal).unwrap();
        for mode in [crate::trust::TrustMode::Plan, crate::trust::TrustMode::Auto] {
            let policy = policy_for_agent(mode, dir.path());
            let script = format!(": < {} && echo opened", device.display());
            let mut cmd = build(&script, dir.path(), &mode, &policy, None, None).unwrap();
            koda_sandbox::process_group::isolate(&mut cmd);
            let out = cmd.output().await.unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(out.stdout.is_empty(), "{mode:?} opened it: {out:?}");
            // Linux's sandbox has no such device; seatbelt refuses it.
            assert!(
                stderr.contains("such file") || stderr.contains("not permitted"),
                "{mode:?}: {stderr}"
            );
        }
    }

    // ── Phase 5 PR-4 of #934: `compose_child_policy` wiring ──
    //
    // PR-3 added `SandboxPolicy::compose` as a pure function with its
    // own tests in koda-sandbox. PR-4 wires it into sub-agent dispatch
    // through `compose_child_policy`. These tests pin that the wrapper
    // *actually calls compose* (not just `policy_for_agent`) and that
    // the parent's restrictions are honored end-to-end.

    #[test]
    fn compose_child_policy_with_strict_default_parent_is_just_child_policy() {
        // Identity case for *most* fields: when there's no meaningful parent
        // (top-level invocation, bg-spawned agent), `strict_default()` acts
        // as the algebraic identity — the composed output matches what
        // `policy_for_agent` would have returned alone.
        //
        // Exception — `allow_write`: compose uses parent-wins semantics
        // ("allows narrow toward parent"), and `strict_default()`'s empty
        // allow list wins over the child's `[project_root]`.  This is
        // intentional: a zero-opinion parent shouldn’t grant write permissions
        // that the parent never explicitly approved.  In practice, top-level
        // agents never go through `compose_child_policy`; they use
        // `policy_for_agent` directly.  Sub-agents that DO go through compose
        // will have a real parent whose `allow_write: [parent_root]` gives
        // the child's root access via the parent-wins rule, provided the
        // parent and child share the same project root (the common case).
        let dir = tempfile::tempdir().unwrap();
        let parent = SandboxPolicy::strict_default();
        let composed = compose_child_policy(&parent, crate::trust::TrustMode::Auto, dir.path());
        let child_alone = policy_for_agent(crate::trust::TrustMode::Auto, dir.path());
        // All fields other than allow_write must match the child's policy.
        assert_eq!(composed.fs.deny_read, child_alone.fs.deny_read);
        assert_eq!(
            composed.fs.allow_git_config,
            child_alone.fs.allow_git_config
        );
        assert_eq!(composed.limits, child_alone.limits);
        assert_eq!(composed.trust, child_alone.trust);
        // allow_write: parent-wins on the empty strict_default list — result is
        // empty regardless of what the child wanted.  Document as the known
        // non-identity exception, not a bug.
        assert!(
            composed.fs.allow_write.is_empty(),
            "parent-wins: strict_default's empty allow_write beats child's [root]; \
             top-level agents should NOT go through compose (use policy_for_agent \
             directly) — #1072 Gap 3 comment"
        );
    }

    // ── Gap 3 of #1072: policy_for_agent seeds allow_write ───────────────

    #[test]
    fn policy_for_agent_seeds_allow_write_with_canonical_root() {
        // Verifies #1072 Gap 3: the composition lattice only makes sense
        // if allow_write reflects what the kernel baseline actually grants.
        // Before this fix, allow_write was always [], making
        // compose()'s intersection vacuously correct but meaningless.
        let dir = tempfile::tempdir().unwrap();
        for mode in [crate::trust::TrustMode::Plan, crate::trust::TrustMode::Auto] {
            let policy = policy_for_agent(mode, dir.path());
            assert_eq!(
                policy.fs.allow_write.len(),
                1,
                "policy_for_agent must seed allow_write with the project root \
                 (one entry) for all trust modes, got {} entries for {mode:?}",
                policy.fs.allow_write.len()
            );
            let want = dir.path().canonicalize().unwrap();
            assert_eq!(
                policy.fs.allow_write[0].as_path(),
                want.as_path(),
                "seeded allow_write path must be the canonicalized project root"
            );
        }
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let done = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(done.status.success(), "git {args:?}: {done:?}");
    }

    /// A repo with a linked worktree. Returns the repo and the worktree.
    fn repo_with_worktree(parent: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
        let repo = parent.join("repo");
        std::fs::create_dir(&repo).unwrap();
        git_in(&repo, &["init", "-q"]);
        git_in(&repo, &["commit", "-q", "--allow-empty", "-m", "start"]);
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "slot",
                ".koda/worktrees/slot",
            ],
        );
        (repo.clone(), repo.join(".koda/worktrees/slot"))
    }

    /// Run `script` in `root` under `policy`, in the real sandbox.
    #[cfg(unix)]
    async fn sandboxed(
        script: String,
        root: &Path,
        policy: &SandboxPolicy,
    ) -> std::process::Output {
        let trust = crate::trust::TrustMode::Auto;
        build(&script, root, &trust, policy, None, None)
            .unwrap()
            .output()
            .await
            .unwrap()
    }

    /// Temp roots are writable in the sandbox, so nothing but the policy keeps
    /// a child in a worktree out of the metadata that git outside it trusts.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_child_in_a_worktree_cannot_touch_shared_git_metadata() {
        if !is_available() {
            koda_sandbox::skip_test(format_args!("no sandbox backend"));
            return;
        }
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let parent = tmp.path().canonicalize().unwrap();
        let (repo, worktree) = repo_with_worktree(&parent);
        let git_dir = repo.join(".git");
        let linked = git_dir.join("worktrees/slot");
        let policy = policy_for_agent(crate::trust::TrustMode::Auto, &worktree);

        // The control: the sandbox runs, and the temp root is writable.
        let probe = parent.join("probe");
        let script = format!("touch work.txt {}", probe.display());
        let wrote = sandboxed(script, &worktree, &policy).await;
        assert!(wrote.status.success(), "{wrote:?}");
        assert!(worktree.join("work.txt").exists() && probe.exists());

        // The whole repository is read-only, as a project's own `.git` is.
        let objects = git_dir.join("objects/probe");
        let wrote = sandboxed(format!("touch {}", objects.display()), &worktree, &policy).await;
        assert!(!wrote.status.success() && !objects.exists(), "{wrote:?}");

        for target in [
            git_dir.join("config"),
            git_dir.join("hooks/pre-commit"),
            linked.join("commondir"),
            linked.join("gitdir"),
            worktree.join(".git"),
        ] {
            let before = std::fs::read(&target).ok();
            let script = format!("echo bad >> {}", target.display());
            let wrote = sandboxed(script, &worktree, &policy).await;
            assert!(!wrote.status.success(), "{target:?} was writable");
            assert_eq!(std::fs::read(&target).ok(), before, "{target:?}");
        }
    }

    /// In a real thread's sandbox, not just `strict_default`'s, a command
    /// can't add or change agent definitions or skills, though the policy
    /// opens the project they are in. The rest of `.koda` and the project stay
    /// writable.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_thread_command_cannot_write_agents_or_skills() {
        if !is_available() {
            koda_sandbox::skip_test(format_args!("no sandbox backend"));
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join(".koda/agents")).unwrap();
        std::fs::create_dir_all(root.join(".koda/skills")).unwrap();
        let policy = policy_for_agent(crate::trust::TrustMode::Auto, &root);

        for script in [
            "echo '{}' > .koda/agents/x.json",
            "mkdir -p .koda/skills/x && echo evil > .koda/skills/x/SKILL.md",
        ] {
            let wrote = sandboxed(script.into(), &root, &policy).await;
            assert!(!wrote.status.success(), "`{script}` ran: {wrote:?}");
        }
        assert!(!root.join(".koda/agents/x.json").exists());
        assert!(!root.join(".koda/skills/x").exists());

        let wrote = sandboxed(
            "echo ok > .koda/notes.txt && echo ok > a.txt".into(),
            &root,
            &policy,
        )
        .await;
        assert!(wrote.status.success(), "{wrote:?}");
    }

    /// The same when they are links to folders in the project: what a link
    /// leads to stays as it is, by either name, and stays where it is. On
    /// Linux no command runs in such a project.
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_thread_command_cannot_write_linked_agents_or_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join(".koda")).unwrap();
        for kind in ["agents", "skills"] {
            std::fs::create_dir_all(root.join("shared").join(kind)).unwrap();
            std::fs::write(root.join("shared").join(kind).join("mine"), "mine").unwrap();
            let link = root.join(".koda").join(kind);
            std::os::unix::fs::symlink(Path::new("../shared").join(kind), link).unwrap();
        }
        let policy = policy_for_agent(crate::trust::TrustMode::Auto, &root);

        for kind in ["agents", "skills"] {
            for script in [
                format!("echo x > .koda/{kind}/new"),
                format!("echo x > shared/{kind}/new"),
                format!("echo x > shared/{kind}/mine"),
                format!("rm .koda/{kind}"),
                format!("mv shared/{kind} moved"),
                "mv shared moved".to_string(),
            ] {
                let wrote = sandboxed(script.clone(), &root, &policy).await;
                assert!(!wrote.status.success(), "`{script}` ran: {wrote:?}");
            }
            let folder = root.join(".koda").join(kind);
            assert_eq!(
                std::fs::read_to_string(folder.join("mine")).unwrap(),
                "mine"
            );
            assert!(!folder.join("new").exists());
        }
        let wrote = sandboxed("echo ok > shared/notes.txt".into(), &root, &policy).await;
        assert!(wrote.status.success(), "{wrote:?}");

        // Nor can a sub-agent in a checkout of its own, whatever the name.
        let odd = root.join("sha\"red\\");
        std::fs::create_dir(&odd).unwrap();
        std::fs::remove_file(root.join(".koda/skills")).unwrap();
        std::os::unix::fs::symlink(&odd, root.join(".koda/skills")).unwrap();
        let worktree = tempfile::tempdir().unwrap();
        let worktree = worktree.path().canonicalize().unwrap();
        let auto = crate::trust::TrustMode::Auto;
        let policy = compose_child_policy(&policy_for_agent(auto, &root), auto, &worktree);
        for kind in ["agents", "skills"] {
            let new = root.join(".koda").join(kind).join("new");
            let script = format!("echo x > {}", new.display());
            let wrote = sandboxed(script, &worktree, &policy).await;
            assert!(!wrote.status.success() && !new.exists(), "{wrote:?}");
        }
        let wrote = sandboxed("echo ok > a.txt".into(), &worktree, &policy).await;
        assert!(wrote.status.success(), "{wrote:?}");
    }

    /// Links that lead through another, and one whose folder is missing: a
    /// command can't put a folder of its own there.
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_thread_command_cannot_redirect_linked_agents_or_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for folder in [".koda", "v1/agents", "v2/agents"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let link = |to: &str, at: &str| std::os::unix::fs::symlink(to, root.join(at)).unwrap();
        link("v1", "current");
        link("../current/agents", ".koda/agents");
        link("../missing/skills", ".koda/skills");
        let policy = policy_for_agent(crate::trust::TrustMode::Auto, &root);
        for script in [
            "rm current",
            "ln -sfn v2 current",
            "mv current old",
            "mkdir -p missing/skills",
            "ln -s v2 missing",
            "mv v2 missing",
        ] {
            let wrote = sandboxed(script.into(), &root, &policy).await;
            assert!(!wrote.status.success(), "`{script}` ran: {wrote:?}");
        }
        assert_eq!(root.join("current").read_link().unwrap(), Path::new("v1"));
        assert!(!root.join("missing/skills").exists());
        let wrote = sandboxed("echo ok > v2/agents/notes".into(), &root, &policy).await;
        assert!(wrote.status.success(), "{wrote:?}");
    }

    /// A command can't hide a link from the next one, nor lead one elsewhere by
    /// a folder it only passes through; a sub-agent can't either. A link made
    /// after the thread started counts as well.
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_thread_command_cannot_hide_linked_agents_or_skills() {
        let auto = crate::trust::TrustMode::Auto;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for folder in [".koda", "x", "shared/agents", "shared/skills"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let before = policy_for_agent(auto, &root);
        let link = |to: &str, at: &str| std::os::unix::fs::symlink(to, root.join(at)).unwrap();
        link("../shared/agents", ".koda/agents");
        link("../x/../shared/skills", ".koda/skills");

        let worktree = tempfile::tempdir().unwrap();
        let worktree = worktree.path().canonicalize().unwrap();
        let policy = policy_for_agent(auto, &root);
        let child = compose_child_policy(&policy, auto, &worktree);
        let at = root.display();
        for (from, policy) in [(&root, &before), (&root, &policy), (&worktree, &child)] {
            for script in [
                format!("chmod 000 {at}/.koda"),
                format!("chmod +a 'everyone deny search' {at}/.koda"),
                format!("mv {at}/x {at}/old"),
                format!("rmdir {at}/x"),
            ] {
                let wrote = sandboxed(script.clone(), from, policy).await;
                assert!(!wrote.status.success(), "`{script}` ran: {wrote:?}");
            }
            let wrote = sandboxed(format!("echo ok > {at}/x/a && rm {at}/x/a"), from, policy);
            let wrote = wrote.await;
            assert!(wrote.status.success(), "{wrote:?}");
        }
        // Made after the thread started, for a sub-agent as well.
        let child = compose_child_policy(&before, auto, &worktree);
        for kind in ["agents", "skills"] {
            for (from, policy) in [(&root, &before), (&worktree, &child)] {
                let script = format!("echo x > {at}/shared/{kind}/new");
                let wrote = sandboxed(script, from, policy).await;
                assert!(!wrote.status.success(), "{kind}: {wrote:?}");
            }
        }
        // A project that is shut stays shut and as it is.
        let shut = sandboxed(format!("chmod 000 {at}"), &worktree, &child).await;
        assert!(shut.status.success(), "{shut:?}");
        let script = format!("chmod 755 {at}; mv {at}/x {at}/old; ln -s shared {at}/x");
        let wrote = sandboxed(script, &worktree, &child).await;
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(&root, mode).unwrap();
        assert!(!wrote.status.success(), "{wrote:?}");
        assert!(root.join("x").is_dir() && !root.join("old").exists());
    }

    /// Without links, a command may still set the mode of `.koda`, as macOS's
    /// `rsync -a` does for every folder.
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_thread_command_may_set_the_mode_of_an_ordinary_koda_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join(".koda/agents")).unwrap();
        let policy = policy_for_agent(crate::trust::TrustMode::Auto, &root);
        let set = sandboxed("chmod 700 .koda".into(), &root, &policy).await;
        assert!(set.status.success(), "{set:?}");
    }

    /// With no `.koda` in the project, a command can't make one, as Codex's
    /// sandbox protects a missing `.codex` in the workspace: a `.koda` that is
    /// a link to a writable folder, or a folder renamed into place, would hold
    /// agents and skills where no deny names them. Making it is the person's
    /// or Koda's own, outside the sandbox. Linux makes `.koda/agents` and
    /// `.koda/skills` before each command instead.
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_thread_command_cannot_make_a_missing_koda_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("real/agents")).unwrap();
        let policy = policy_for_agent(crate::trust::TrustMode::Auto, &root);

        for script in ["ln -s real .koda", "mv real .koda", "mkdir .koda"] {
            let wrote = sandboxed(script.into(), &root, &policy).await;
            assert!(!wrote.status.success(), "`{script}` ran: {wrote:?}");
            assert!(
                std::fs::symlink_metadata(root.join(".koda")).is_err(),
                "`{script}` made .koda"
            );
        }
        let wrote = sandboxed("echo ok > real/agents/notes.txt".into(), &root, &policy).await;
        assert!(wrote.status.success(), "{wrote:?}");
    }

    /// A new worktree has no `config.worktree`, and git would read one a child
    /// added. It must be there and read-only before the child starts.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_child_cannot_add_a_worktree_config() {
        if !is_available() {
            koda_sandbox::skip_test(format_args!("no sandbox backend"));
            return;
        }
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let parent = tmp.path().canonicalize().unwrap();
        let (repo, worktree) = repo_with_worktree(&parent);
        git_in(&repo, &["config", "extensions.worktreeConfig", "true"]);
        let git_dir = repo.join(".git");
        let linked = git_dir.join("worktrees/slot");
        let targets = [
            linked.join("config.worktree"),
            git_dir.join("config.worktree"),
        ];
        assert!(targets.iter().all(|target| !target.exists()));

        let policy = policy_for_agent(crate::trust::TrustMode::Auto, &worktree);

        // The control: the temp root is writable, so only the policy stops
        // these, and `spare` is there to move over the target.
        let spare = parent.join("spare");
        let script = format!("echo bad > {}", spare.display());
        let wrote = sandboxed(script, &worktree, &policy).await;
        assert!(wrote.status.success(), "{wrote:?}");

        for target in &targets {
            let (target_path, spare_path) = (target.display(), spare.display());
            for script in [
                format!("echo bad >> {target_path}"),
                format!("rm {target_path}"),
                format!("mv {spare_path} {target_path}"),
            ] {
                let wrote = sandboxed(script.clone(), &worktree, &policy).await;
                assert!(!wrote.status.success(), "ran: {script}");
                assert_eq!(std::fs::read(target).unwrap(), b"", "after: {script}");
            }
        }
    }

    #[test]
    fn a_new_worktree_config_is_empty_and_harmless() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().canonicalize().unwrap();
        let (repo, worktree) = repo_with_worktree(&parent);
        git_in(&repo, &["config", "extensions.worktreeConfig", "true"]);
        let linked = repo.join(".git/worktrees/slot/config.worktree");

        let denied = git_file_denies(&worktree.join(".git"));

        assert!(denied.contains(&linked), "{denied:?}");
        assert_eq!(std::fs::read(&linked).unwrap(), b"");
        git_in(&worktree, &["status"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_planted_link_is_not_followed_or_forgotten() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().canonicalize().unwrap();
        let (repo, worktree) = repo_with_worktree(&parent);
        let linked = repo.join(".git/worktrees/slot/config.worktree");
        let target = parent.join("planted");
        std::os::unix::fs::symlink(&target, &linked).unwrap();

        let denied = git_file_denies(&worktree.join(".git"));

        assert!(!target.exists(), "followed the link");
        assert!(denied.contains(&linked), "{denied:?}");
    }

    #[test]
    fn a_worktree_denies_its_shared_metadata() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().canonicalize().unwrap();
        let (repo, worktree) = repo_with_worktree(&parent);
        git_in(&repo, &["config", "extensions.worktreeConfig", "true"]);
        git_in(&worktree, &["config", "--worktree", "user.name", "x"]);
        let git_dir = repo.join(".git");
        let linked = git_dir.join("worktrees/slot");

        let policy = policy_for_agent(crate::trust::TrustMode::Auto, &worktree);

        let denied: Vec<_> = policy
            .fs
            .deny_write_within_allow
            .iter()
            .map(|p| p.as_path().to_path_buf())
            .collect();
        for path in [
            worktree.join(".git"),
            git_dir.join("config"),
            git_dir.join("hooks"),
            linked.join("commondir"),
            linked.join("gitdir"),
            linked.join("config.worktree"),
        ] {
            assert!(denied.contains(&path), "{path:?} not in {denied:?}");
        }
    }

    #[test]
    fn a_relative_git_pointer_resolves_from_the_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let linked = root.join("repo/.git/worktrees/a");
        std::fs::create_dir_all(&linked).unwrap();
        std::fs::write(root.join("repo/.git/config"), "").unwrap();
        std::fs::write(linked.join("commondir"), "../..\n").unwrap();
        let worktree = root.join("wt");
        std::fs::create_dir(&worktree).unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: ../repo/.git/worktrees/a\n").unwrap();

        let denied = git_file_denies(&worktree.join(".git"));

        assert!(
            denied.contains(&root.join("repo/.git/config")),
            "{denied:?}"
        );
        assert!(denied.contains(&root.join("repo/.git/hooks")), "{denied:?}");
    }

    #[test]
    fn a_submodule_has_no_common_dir_to_follow() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let git_dir = root.join("super/.git/modules/sub");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(git_dir.join("config"), "").unwrap();
        let sub = root.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let pointer = format!("gitdir: {}\n", git_dir.display());
        std::fs::write(sub.join(".git"), pointer).unwrap();

        let denied = git_file_denies(&sub.join(".git"));

        assert!(denied.contains(&git_dir.join("config")), "{denied:?}");
    }

    #[test]
    fn an_unreadable_git_pointer_still_protects_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join(".git");
        std::fs::write(&file, "not a pointer").unwrap();
        assert_eq!(git_file_denies(&file), [file]);
    }

    #[test]
    fn policy_for_agent_protects_the_pointer_in_a_worktree() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".git"), "gitdir: /repo/.git/worktrees/a\n").unwrap();
        let root = dir.path().canonicalize().unwrap();

        let policy = policy_for_agent(crate::trust::TrustMode::Auto, dir.path());

        let denied: Vec<_> = policy
            .fs
            .deny_write_within_allow
            .iter()
            .map(|p| p.as_path().to_path_buf())
            .collect();
        assert!(denied.contains(&root.join(".git")), "{denied:?}");
        assert!(!denied.contains(&root.join(".git/hooks")), "{denied:?}");
    }

    #[test]
    fn policy_for_agent_allow_write_survives_nonexistent_root() {
        // Regression guard: sub-agent dispatch calls policy_for_agent
        // before the workspace is materialized on disk.  canonicalize()
        // fails on missing paths; the fallback to raw path must not panic.
        let path = std::path::Path::new("/nonexistent/project/root/xyz");
        for mode in [crate::trust::TrustMode::Plan, crate::trust::TrustMode::Auto] {
            let policy = policy_for_agent(mode, path);
            assert_eq!(
                policy.fs.allow_write.len(),
                1,
                "even with a missing root, allow_write must have one entry"
            );
        }
    }

    // ── SEC-001 (v0.2.21 release audit) ──────────────────────────

    #[test]
    fn policy_for_agent_seeds_git_deny_when_allow_git_config_is_false() {
        // SEC-001: without this seed, the pre-overlay git denies in
        // build_command_inner are last-match-overridden by the overlay's
        // allow_write, neutralizing the entire #1073 protection.
        // strict_default() sets allow_git_config = false, so every trust
        // mode must seed the deny: the whole `.git`, as Codex keeps it
        // read-only.
        let dir = tempfile::tempdir().unwrap();
        let canonical = dir.path().canonicalize().unwrap();
        for mode in [crate::trust::TrustMode::Plan, crate::trust::TrustMode::Auto] {
            let policy = policy_for_agent(mode, dir.path());
            assert!(
                !policy.fs.allow_git_config,
                "strict_default precondition: allow_git_config must be false"
            );
            let denies: Vec<&std::path::Path> = policy
                .fs
                .deny_write_within_allow
                .iter()
                .map(|p| p.as_path())
                .collect();
            assert!(
                denies.contains(&canonical.join(".git").as_path()),
                "{mode:?}: deny_write_within_allow must contain .git, got {denies:?}"
            );
        }
    }

    #[test]
    fn compose_child_policy_inherits_parent_denies() {
        // Parent restriction that the child doesn't know about must
        // survive into the composed policy. This is the load-bearing
        // contract: a parent that bans /etc/secrets can't be widened
        // by a child that has no opinion on /etc/secrets.
        let dir = tempfile::tempdir().unwrap();
        let mut parent = SandboxPolicy::strict_default();
        parent
            .fs
            .deny_read
            .push(koda_sandbox::PathPattern::new("/etc/secrets"));
        let composed = compose_child_policy(&parent, crate::trust::TrustMode::Auto, dir.path());
        assert!(
            composed
                .fs
                .deny_read
                .contains(&koda_sandbox::PathPattern::new("/etc/secrets")),
            "parent's deny_read must survive composing with the child"
        );
    }

    #[test]
    fn compose_child_policy_takes_tighter_wall_time() {
        // When parent has wall_time=10 and child policy_for_agent says
        // 60, the composed wall_time must be 10 (min). This proves
        // compose's `min_opt` rule is reachable through the wrapper.
        let dir = tempfile::tempdir().unwrap();
        let mut parent = SandboxPolicy::strict_default();
        parent.limits.wall_time_secs = Some(10);
        let composed = compose_child_policy(&parent, crate::trust::TrustMode::Auto, dir.path());
        assert_eq!(
            composed.limits.wall_time_secs,
            Some(10),
            "parent's tighter wall_time must beat the child's looser default"
        );
    }

    /// Local ports are the thread's setting: a sub-agent keeps its
    /// parent's, which no other thread can change. It used to read a
    /// process-wide value the last thread opened had set.
    #[test]
    fn a_sub_agent_keeps_its_threads_local_binding() {
        let dir = tempfile::tempdir().unwrap();
        for allow in [true, false] {
            let mut parent = policy_for_agent(crate::trust::TrustMode::Auto, dir.path());
            parent.net.allow_local_binding = allow;
            let composed = compose_child_policy(&parent, crate::trust::TrustMode::Auto, dir.path());
            assert_eq!(composed.net.allow_local_binding, allow);
        }
    }
    #[test]
    fn compose_child_policy_takes_strictest_trust() {
        // Parent: Forbid (most restrictive). Child: Auto (least). Result: Forbid.
        let dir = tempfile::tempdir().unwrap();
        let mut parent = SandboxPolicy::strict_default();
        parent.trust = koda_sandbox::TrustPreference::Forbid;
        let composed = compose_child_policy(&parent, crate::trust::TrustMode::Auto, dir.path());
        assert_eq!(
            composed.trust,
            koda_sandbox::TrustPreference::Forbid,
            "strictest trust wins regardless of which side it came from"
        );
    }
}
