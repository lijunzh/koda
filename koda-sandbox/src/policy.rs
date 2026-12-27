//! Sandbox policy data types — the schema callers use to describe the
//! capabilities a sandbox slot should have.
//!
//! Schema mirrors the design in <https://github.com/lijunzh/koda/issues/934>
//! §4.2. Every field is enforced; the crate's README lists where.

use std::path::{Path, PathBuf};

/// Path pattern for FS policy rules.
///
/// Phase 0–1: plain absolute path, exact-prefix matching.
/// Phase 2+: may grow glob/regex variants behind an enum once the
/// requirement is real (YAGNI).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PathPattern(pub PathBuf);

impl PathPattern {
    /// Construct a new pattern from any path-convertible value.
    pub fn new(p: impl Into<PathBuf>) -> Self {
        Self(p.into())
    }

    /// Borrow the underlying path.
    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

impl<P: Into<PathBuf>> From<P> for PathPattern {
    fn from(p: P) -> Self {
        Self::new(p)
    }
}

/// Domain pattern for network policy rules.
///
/// Phase 0–2: raw string, exact match.
/// Phase 3: wildcard support (`*.npmjs.org`) — semantics TBD with the
/// proxy implementation so the consumer can compile the pattern once.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DomainPattern(pub String);

impl DomainPattern {
    /// Construct a new pattern from any string-convertible value.
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
}

/// Filesystem policy. Two-layer rules per Claude Code's pattern: an outer
/// allow/deny plus a same-direction inner exception list (e.g. allow writes
/// to `~/work` *except* `~/work/.secrets`).
///
/// Phase 0 ignores all fields — the seatbelt/bwrap builders use the
/// hardcoded defaults from [`crate::defaults`]. Phase 1 wires them in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct FsPolicy {
    /// Closed folders and files: a command can't read, change, move or
    /// replace them, nor move a folder above one. Also what a command that
    /// the user let out of the sandbox is held to ([`crate::outside`]).
    /// Absolute and resolved, as the kernel names them.
    pub deny_read: Vec<PathPattern>,

    /// What is open inside a closed folder. The nearest of the two lists
    /// decides ([`Self::closes`]), so a closed folder can be in an open one in
    /// a closed one. What is open here is open as the rest of the policy has
    /// it: this lets nothing be written that was read-only.
    pub allow_read_within_deny: Vec<PathPattern>,

    /// Files, folders and links that decide what is closed, such as a link that
    /// leads to a closed folder. They can be read, and stay as and where they
    /// are, for a command outside the sandbox too.
    pub held: Vec<PathPattern>,

    /// Paths whose writes are permitted. Anything not in this list is
    /// write-denied (allowlist semantics — matches Codex `writable_roots`).
    pub allow_write: Vec<PathPattern>,

    /// Carve-outs *inside* `allow_write` that remain write-denied
    /// (e.g. `.koda/agents` inside the project root).
    pub deny_write_within_allow: Vec<PathPattern>,

    /// Whether `git config` writes are permitted. Off by default to
    /// prevent agents from registering `core.fsmonitor` hooks → RCE.
    pub allow_git_config: bool,

    /// The terminal Koda opened for this one command (`Bash` with `tty`):
    /// the command may read, write and control it, and `/dev/tty`, which is
    /// that terminal for it. Only this device: other terminals, the user's
    /// own among them, stay closed. Set per command, never from config.
    pub terminal: Option<std::path::PathBuf>,
}

impl FsPolicy {
    /// Whether `path`, resolved, is closed: the nearest entry at or above it
    /// is in [`Self::deny_read`]. A path in both lists is closed.
    pub fn closes(&self, path: &Path) -> bool {
        let nearest = |list: &[PathPattern]| {
            list.iter()
                .map(PathPattern::as_path)
                .filter(|entry| path.starts_with(entry))
                .map(|entry| entry.components().count())
                .max()
        };
        match (
            nearest(&self.deny_read),
            nearest(&self.allow_read_within_deny),
        ) {
            (Some(closed), Some(open)) => closed >= open,
            (closed, _) => closed.is_some(),
        }
    }

    /// What mustn't be moved, nor a folder above it: the closed folders, what is
    /// open in them, and [`Self::held`].
    #[cfg(target_os = "linux")]
    pub(crate) fn stay_in_place(&self) -> Vec<PathBuf> {
        let borders = self.borders().into_iter().map(|(path, _)| path);
        let held = self.held.iter().map(|path| path.as_path().to_path_buf());
        borders.chain(held).collect()
    }

    /// Where closed and open meet, outermost first: each path at which the
    /// answer of [`Self::closes`] differs from the folder it is in, and
    /// whether it is closed. What the backends render, so that an entry that
    /// changes nothing makes no rule.
    pub(crate) fn borders(&self) -> Vec<(PathBuf, bool)> {
        let entries = self.deny_read.iter().chain(&self.allow_read_within_deny);
        let mut borders: Vec<(PathBuf, bool)> = entries
            .map(PathPattern::as_path)
            .filter(|path| self.closes(path) != path.parent().is_some_and(|up| self.closes(up)))
            .map(|path| (path.to_path_buf(), self.closes(path)))
            .collect();
        borders.sort_by(|(a, _), (b, _)| {
            let depth = |path: &Path| path.components().count();
            depth(a).cmp(&depth(b)).then_with(|| a.cmp(b))
        });
        borders.dedup();
        borders
    }
}

/// Network egress policy. All fields are Phase-3 territory — the runtime
/// ignores them in Phase 0–2.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct NetPolicy {
    /// Domain allowlist. Empty + `denied_domains` empty == allow-all
    /// (Phase 0 behavior). Empty + `denied_domains` nonempty == deny-list
    /// semantics. Nonempty == allow-list semantics, denies override.
    pub allowed_domains: Vec<DomainPattern>,

    /// Always-denied domains (overrides `allowed_domains`).
    pub denied_domains: Vec<DomainPattern>,

    /// Whether sandboxed processes may bind to local ports (e.g. dev servers).
    pub allow_local_binding: bool,

    /// Optional MITM proxy chaining (corporate CA support). When `Some`,
    /// outbound TLS is decrypted and re-encrypted via the configured CA.
    pub mitm: Option<MitmConfig>,

    /// macOS-only: relax network sandboxing to permit Apple `trustd`
    /// callbacks and Go-binary TLS verification. Off by default.
    pub weaker_macos_isolation: bool,

    /// No network at all, not even through the proxy, as Codex's read-only
    /// policy has (`network_access: false`). Localhost ports still work.
    pub offline: bool,
}

/// Corporate MITM proxy configuration.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MitmConfig {
    /// Path to the trusted CA bundle (Zscaler / corp PKI).
    pub ca_bundle: PathBuf,

    /// Per-domain Unix socket map: traffic to `domain` is forwarded to
    /// the specified socket instead of the default proxy.
    pub socket_map: Vec<(String, PathBuf)>,
}

/// Per-process resource limits. Phase 0 placeholder; enforcement lands in
/// Phase 5 per the issue's roadmap. Using `Option<u64>` so absent ==
/// "no limit" without needing a magic sentinel value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct ResourceLimits {
    /// Max CPU time (seconds). `None` = unlimited.
    pub cpu_time_secs: Option<u64>,
    /// Max wall-clock time (seconds). `None` = unlimited.
    pub wall_time_secs: Option<u64>,
    /// Max resident set size (bytes). `None` = unlimited.
    pub max_rss_bytes: Option<u64>,
    /// Max open file descriptors. `None` = unlimited.
    pub max_open_fds: Option<u64>,
    /// Max stdout/stderr bytes per process. `None` = unlimited.
    pub max_output_bytes: Option<u64>,
}

/// Codex-style trust preference. Orthogonal to the FS/net policy: this
/// controls *whether the user is asked*, not *what is allowed*.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TrustPreference {
    /// Auto-approve any tool call the policy permits.
    #[default]
    Auto,
    /// Always require explicit user confirmation, even when allowed.
    Require,
    /// Never run; reject regardless of policy verdict.
    Forbid,
}

/// Top-level sandbox policy. One per slot; sub-agent slots inherit and
/// `restrict()` from the parent (Phase 5 — `EffectiveSandboxPermissions::compose`).
///
/// # A policy is never read from a file
///
/// The trust mode sets the policy, via
/// `koda_core::sandbox::policy_for_agent`, and the settings that open more
/// (`[sandbox]` in the user's own config file) are applied to it in code,
/// one named permission at a time. It can't come from a config file or a
/// project: the type isn't `Deserialize`, and that is on purpose.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct SandboxPolicy {
    /// Filesystem rules (read/write deny + allow).
    pub fs: FsPolicy,
    /// Network egress rules.
    pub net: NetPolicy,
    /// Per-process resource limits.
    pub limits: ResourceLimits,
    /// Whether to ask the user before running (Codex pattern).
    pub trust: TrustPreference,
}

impl SandboxPolicy {
    /// Phase 0 sentinel: the policy used by [`crate::current_runtime`]'s
    /// transform when called via the `koda-core::sandbox` shim. All fields empty/default — runtime falls back to the
    /// hardcoded defaults in [`crate::defaults`], which preserves the
    /// pre-#934 Strict-mode behavior byte-for-byte.
    ///
    /// Phase 1+ callers should construct policies explicitly.
    pub fn strict_default() -> Self {
        Self::default()
    }

    /// Compose a parent policy with a child override, producing a policy
    /// that is **strictly no more permissive than either input**.
    ///
    /// Phase 5 of #934 (`EffectiveSandboxPermissions::compose` in Codex).
    /// The composition rules are intentionally simple and one-directional:
    /// the child can only *narrow* the parent's surface, never widen it.
    /// This matches the security intuition that a forked sub-agent should
    /// inherit the parent's restrictions and add its own on top — the
    /// parent's denies are floors, the parent's allows are ceilings.
    ///
    /// ## Per-field semantics
    ///
    /// | Field                                  | Rule           | Why                                                  |
    /// |----------------------------------------|----------------|------------------------------------------------------|
    /// | `fs.deny_read` / `fs.deny_write_*`     | union          | Either parent or child deny → deny (denies grow)     |
    /// | `fs.allow_read_within_deny`            | open in both   | A folder one side closed isn't reopened by the other |
    /// | `fs.held`                              | union          | What either side holds in place stays                |
    /// | `fs.allow_write`                       | parent values  | Child can't *widen* writable area (intersection ≈ parent when child empty) |
    /// | `fs.allow_git_config`                  | logical AND    | Both must permit                                     |
    /// | `net.denied_domains`                   | union          | Symmetric to fs denies                               |
    /// | `net.allowed_domains`                  | parent values  | Child can't add allowed domains                      |
    /// | `net.allow_local_binding`              | logical AND    | Both must permit                                     |
    /// | `net.weaker_macos_isolation`           | logical AND    | Weakening requires *both* sides to opt in            |
    /// | `net.mitm`                             | parent value   | MITM is a thread-wide config; sub-agents don't change it |
    /// | `limits.*`                             | minimum        | Tighter resource cap wins                            |
    /// | `trust`                                | strictest      | `Forbid` > `Require` > `Auto`                        |
    ///
    /// ## Why intersection-as-parent for allow lists (not true set intersection)
    ///
    /// True set intersection of path patterns is gnarly: `/work` and
    /// `/work/subdir` should overlap (subdir is contained in work) but
    /// string-equal pattern intersection would drop both. Until we have
    /// a real path-prefix lattice, we use the conservative rule
    /// "child can't add new allows" — if the child wants a narrower
    /// allow list, it should construct it explicitly *instead of* the
    /// parent's, and the empty-child case (most common) reduces to
    /// inheriting the parent's allows verbatim. PR-4+ may revisit.
    ///
    /// ## Idempotence
    ///
    /// `compose(p, default()) == p` and `compose(default(), c)` produces
    /// a policy with `c`'s denies (union with empty = `c`'s denies),
    /// empty allows (parent had none to inherit), and `c`'s limits/trust.
    /// In practice this means "composing onto strict_default is a no-op
    /// for denies but loses the child's allows" — callers building from
    /// a permissive base should populate the parent's allow lists first.
    pub fn compose(parent: &Self, child: &Self) -> Self {
        Self {
            fs: FsPolicy {
                deny_read: union(&parent.fs.deny_read, &child.fs.deny_read),
                allow_read_within_deny: union(
                    &open_in(&parent.fs, &child.fs),
                    &open_in(&child.fs, &parent.fs),
                ),
                held: union(&parent.fs.held, &child.fs.held),
                // Allows narrow toward parent: see method docs.
                allow_write: parent.fs.allow_write.clone(),
                deny_write_within_allow: union(
                    &parent.fs.deny_write_within_allow,
                    &child.fs.deny_write_within_allow,
                ),
                allow_git_config: parent.fs.allow_git_config && child.fs.allow_git_config,
                // A command's own terminal, not something to inherit.
                terminal: None,
            },
            net: NetPolicy {
                allowed_domains: parent.net.allowed_domains.clone(),
                denied_domains: union(&parent.net.denied_domains, &child.net.denied_domains),
                allow_local_binding: parent.net.allow_local_binding
                    && child.net.allow_local_binding,
                mitm: parent.net.mitm.clone(),
                weaker_macos_isolation: parent.net.weaker_macos_isolation
                    && child.net.weaker_macos_isolation,
                offline: parent.net.offline || child.net.offline,
            },
            limits: ResourceLimits {
                cpu_time_secs: min_opt(parent.limits.cpu_time_secs, child.limits.cpu_time_secs),
                wall_time_secs: min_opt(parent.limits.wall_time_secs, child.limits.wall_time_secs),
                max_rss_bytes: min_opt(parent.limits.max_rss_bytes, child.limits.max_rss_bytes),
                max_open_fds: min_opt(parent.limits.max_open_fds, child.limits.max_open_fds),
                max_output_bytes: min_opt(
                    parent.limits.max_output_bytes,
                    child.limits.max_output_bytes,
                ),
            },
            trust: strictest_trust(parent.trust, child.trust),
        }
    }
}

/// What `fs` opens in its closed folders that `other` doesn't close.
fn open_in(fs: &FsPolicy, other: &FsPolicy) -> Vec<PathPattern> {
    let open = fs.allow_read_within_deny.iter();
    open.filter(|path| !other.closes(path.as_path()))
        .cloned()
        .collect()
}

/// De-duplicated union of two pattern slices, preserving parent-first
/// order so debug output stays predictable across composes. `Vec` (not
/// `HashSet`) because policies are tiny.
fn union<T: Clone + PartialEq>(a: &[T], b: &[T]) -> Vec<T> {
    let mut out = a.to_vec();
    for x in b {
        if !out.contains(x) {
            out.push(x.clone());
        }
    }
    out
}

/// Tighter limit wins. `None` = unlimited; presence beats absence.
fn min_opt(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (None, None) => None,
        (Some(x), None) | (None, Some(x)) => Some(x),
        (Some(x), Some(y)) => Some(x.min(y)),
    }
}

/// Strictest trust wins: `Forbid` > `Require` > `Auto`.
fn strictest_trust(a: TrustPreference, b: TrustPreference) -> TrustPreference {
    use TrustPreference::*;
    match (a, b) {
        (Forbid, _) | (_, Forbid) => Forbid,
        (Require, _) | (_, Require) => Require,
        _ => Auto,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_is_empty_and_auto() {
        let p = SandboxPolicy::default();
        assert!(p.fs.deny_read.is_empty());
        assert!(p.fs.allow_write.is_empty());
        assert!(p.net.allowed_domains.is_empty());
        assert_eq!(p.trust, TrustPreference::Auto);
    }

    #[test]
    fn strict_default_matches_default() {
        // Phase 0 invariant: strict_default() is just default(). Future
        // phases may diverge.
        assert_eq!(SandboxPolicy::strict_default(), SandboxPolicy::default());
    }

    #[test]
    fn compose_with_default_child_is_identity_for_parent_denies() {
        let parent = SandboxPolicy {
            fs: FsPolicy {
                deny_read: vec!["/etc/shadow".into()],
                allow_write: vec!["/work".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        let composed = SandboxPolicy::compose(&parent, &SandboxPolicy::default());
        assert_eq!(composed.fs.deny_read, parent.fs.deny_read);
        assert_eq!(composed.fs.allow_write, parent.fs.allow_write);
    }

    #[test]
    fn compose_unions_denies_so_child_can_add_restrictions() {
        let parent = SandboxPolicy {
            fs: FsPolicy {
                deny_read: vec!["/etc/shadow".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        let child = SandboxPolicy {
            fs: FsPolicy {
                deny_read: vec!["/etc/passwd".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        let composed = SandboxPolicy::compose(&parent, &child);
        assert!(composed.fs.deny_read.contains(&"/etc/shadow".into()));
        assert!(composed.fs.deny_read.contains(&"/etc/passwd".into()));
        assert_eq!(
            composed.fs.deny_read.len(),
            2,
            "union should de-duplicate, not just concat"
        );
    }

    #[test]
    fn compose_union_dedupes_overlapping_denies() {
        let p = SandboxPolicy {
            fs: FsPolicy {
                deny_read: vec!["/a".into(), "/b".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        let c = SandboxPolicy {
            fs: FsPolicy {
                deny_read: vec!["/b".into(), "/c".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        let composed = SandboxPolicy::compose(&p, &c);
        assert_eq!(composed.fs.deny_read.len(), 3, "a, b, c — b appears once");
    }

    fn closing(closed: &[&str], open: &[&str]) -> SandboxPolicy {
        let paths = |list: &[&str]| list.iter().map(|path| (*path).into()).collect();
        SandboxPolicy {
            fs: FsPolicy {
                deny_read: paths(closed),
                allow_read_within_deny: paths(open),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn the_nearest_entry_decides_what_is_closed() {
        let fs = closing(&["/v/private", "/v/private/a/keys"], &["/v/private/a"]).fs;
        for (path, closed) in [
            ("/v", false),
            ("/v/private", true),
            ("/v/private-not", false),
            ("/v/private/b/note.md", true),
            ("/v/private/a", false),
            ("/v/private/a/note.md", false),
            ("/v/private/a/keys/k", true),
        ] {
            assert_eq!(fs.closes(Path::new(path)), closed, "{path}");
        }
        let both = closing(&["/v"], &["/v"]).fs;
        assert!(both.closes(Path::new("/v/x")), "closed wins a tie");
    }

    #[test]
    fn an_entry_that_changes_nothing_is_no_border() {
        let fs = closing(&["/v", "/v/again", "/v/a/keys"], &["/v/a", "/elsewhere"]).fs;
        let borders: Vec<(PathBuf, bool)> = vec![
            ("/v".into(), true),
            ("/v/a".into(), false),
            ("/v/a/keys".into(), true),
        ];
        assert_eq!(fs.borders(), borders);
    }

    /// A sub-agent can't open what its parent has closed, nor the other way
    /// round, whatever either lists as open.
    #[test]
    fn composing_closes_what_either_side_closes() {
        let policies = [
            closing(&[], &[]),
            closing(&["/v"], &[]),
            closing(&["/v"], &["/v/a"]),
            closing(&["/v"], &["/v/a/b"]),
            closing(&["/v", "/v/a/b"], &["/v/a", "/v/a/b/c"]),
            closing(&["/v/a"], &["/v/a/b"]),
            closing(&["/v/a/b/c"], &["/v", "/v/a/b"]),
        ];
        let paths = [
            "/",
            "/v",
            "/v/x",
            "/v/a",
            "/v/a/x",
            "/v/a/b",
            "/v/a/b/x",
            "/v/a/b/c/x",
        ];
        for parent in &policies {
            for child in &policies {
                let composed = SandboxPolicy::compose(parent, child);
                for path in paths.map(Path::new) {
                    assert_eq!(
                        composed.fs.closes(path),
                        parent.fs.closes(path) || child.fs.closes(path),
                        "{path:?} of {:?} and {:?}",
                        parent.fs,
                        child.fs
                    );
                }
            }
        }
    }

    #[test]
    fn compose_drops_child_allow_writes_so_child_cannot_widen() {
        // Anti-privilege-escalation: child requesting a new writable
        // directory must not be granted it via compose. Child has to
        // be installed with that allow already (via the constructor),
        // and the parent has to permit it.
        let parent = SandboxPolicy {
            fs: FsPolicy {
                allow_write: vec!["/work".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        let child = SandboxPolicy {
            fs: FsPolicy {
                allow_write: vec!["/etc".into(), "/work".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        let composed = SandboxPolicy::compose(&parent, &child);
        assert_eq!(
            composed.fs.allow_write,
            vec![PathPattern::new("/work")],
            "child cannot smuggle in /etc by listing it in its own allow_write"
        );
    }

    #[test]
    fn compose_allow_git_config_is_logical_and() {
        for (parent_b, child_b, want) in [
            (true, true, true),
            (true, false, false),
            (false, true, false),
            (false, false, false),
        ] {
            let p = SandboxPolicy {
                fs: FsPolicy {
                    allow_git_config: parent_b,
                    ..Default::default()
                },
                ..Default::default()
            };
            let c = SandboxPolicy {
                fs: FsPolicy {
                    allow_git_config: child_b,
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(
                SandboxPolicy::compose(&p, &c).fs.allow_git_config,
                want,
                "parent={parent_b} child={child_b}"
            );
        }
    }

    #[test]
    fn compose_limits_take_minimum_with_none_meaning_unlimited() {
        let parent = SandboxPolicy {
            limits: ResourceLimits {
                wall_time_secs: Some(60),
                max_rss_bytes: None, // parent: unlimited
                ..Default::default()
            },
            ..Default::default()
        };
        let child = SandboxPolicy {
            limits: ResourceLimits {
                wall_time_secs: Some(30),  // tighter
                max_rss_bytes: Some(1024), // child sets a limit, parent had none
                ..Default::default()
            },
            ..Default::default()
        };
        let c = SandboxPolicy::compose(&parent, &child);
        assert_eq!(c.limits.wall_time_secs, Some(30), "tighter wins");
        assert_eq!(
            c.limits.max_rss_bytes,
            Some(1024),
            "presence beats absence — a stated limit always restricts an unlimited side"
        );
        assert_eq!(c.limits.cpu_time_secs, None, "both unlimited → unlimited");
    }

    #[test]
    fn compose_trust_picks_strictest() {
        use TrustPreference::*;
        // Symmetry matrix — strictest_trust must be commutative.
        for (a, b, want) in [
            (Auto, Auto, Auto),
            (Auto, Require, Require),
            (Require, Auto, Require),
            (Require, Require, Require),
            (Auto, Forbid, Forbid),
            (Forbid, Auto, Forbid),
            (Require, Forbid, Forbid),
            (Forbid, Require, Forbid),
            (Forbid, Forbid, Forbid),
        ] {
            let p = SandboxPolicy {
                trust: a,
                ..Default::default()
            };
            let c = SandboxPolicy {
                trust: b,
                ..Default::default()
            };
            assert_eq!(
                SandboxPolicy::compose(&p, &c).trust,
                want,
                "trust({a:?}, {b:?})"
            );
        }
    }

    #[test]
    fn compose_idempotent_with_self() {
        // compose(p, p) == p when p has no duplicate-causing fields.
        // Defensive: catches any rule that mutates the parent on echo.
        let p = SandboxPolicy {
            fs: FsPolicy {
                deny_read: vec!["/a".into()],
                allow_write: vec!["/work".into()],
                allow_git_config: true,
                ..Default::default()
            },
            limits: ResourceLimits {
                wall_time_secs: Some(45),
                ..Default::default()
            },
            trust: TrustPreference::Require,
            ..Default::default()
        };
        assert_eq!(
            SandboxPolicy::compose(&p, &p),
            p,
            "composing a policy with itself must equal the original"
        );
    }

    #[test]
    fn compose_mitm_inherited_from_parent_only() {
        // MITM is thread-wide config, not a sub-agent-overridable knob.
        let mitm = MitmConfig {
            ca_bundle: "/cert.pem".into(),
            socket_map: vec![],
        };
        let parent = SandboxPolicy {
            net: NetPolicy {
                mitm: Some(mitm.clone()),
                ..Default::default()
            },
            ..Default::default()
        };
        let child = SandboxPolicy::default(); // no MITM
        assert_eq!(
            SandboxPolicy::compose(&parent, &child).net.mitm,
            Some(mitm),
            "parent MITM must survive composing with a no-MITM child"
        );
    }
}
