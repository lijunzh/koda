//! Unified trust mode — the single permission knob for Koda.
//!
//! One enum, Plan or Auto, controls both the sandbox and what asks first.
//! Users see one concept, one CLI flag (`--mode`), one status bar word.
//! Approvals follow Codex: the sandbox is the boundary, and a command that
//! needs more asks to leave it (`outside_sandbox`, Codex's escalation).
//!
//! See [`docs/src/approval.md`](https://lijunzh.github.io/koda/approval.html)
//! for the user-facing model.
//!
//! ## Trust modes
//!
//! | Mode | Sandbox | Asks first | Use case |
//! |------|---------|------------|----------|
//! | **Plan** | project read-only | nothing runs that could change it; edits refused | Planning with the user (`/plan`, Shift+Tab), read-only sub-agents, `koda exec --mode plan` |
//! | **Auto** | project read+write | leaving the sandbox, dangerous commands, the notes vault | Coding (the default) |
//!
//! Plan runs every shell command in its read-only kernel sandbox
//! ([`policy_for_agent`](crate::sandbox::policy_for_agent)), as Codex's
//! read-only mode does, so a command needs no verdict to run there. Its
//! model is told each Plan turn to propose a plan, which the TUI offers to
//! implement in Auto. Sub-agents reach Plan through their JSON
//! `"trust": "plan"` and parent clamping.
//!
//! ## Top-level (interactive) decision matrix
//!
//! Used by [`check_tool()`](crate::trust::check_tool) when a human is at
//! the keyboard.
//!
//! | Behavior | Plan | Auto |
//! |---|---|---|
//! | ReadOnly tools | ✅ auto | ✅ auto |
//! | A shell command | ✅ auto, read-only sandbox | ✅ auto |
//! | Other changes (edits, remote actions) | ❌ deny | ✅ auto |
//! | Destructive | ❌ deny | ⚠️ confirm |
//! | Leaving the sandbox | ❌ deny | ⚠️ confirm |
//! | Outside project | ❌ deny | ⚠️ confirm, but the file tools refuse the path first |
//! | The notes vault (`notes_vault`) | ❌ deny | ⚠️ confirm; "this thread" covers the vault |
//!
//! **Destructive confirms in Auto** (#1251): the sandbox can't undo an
//! `rm -rf` inside the project or a `git push --force`.
//!
//! ## Sub-agents
//!
//! A sub-agent's calls go through the same matrix, as Claude Code's
//! sub-agents inherit the thread's mode and rules. What would ask for the
//! main agent asks for a sub-agent too, in the main thread, naming it
//! (`approval_flow::Approver`); with nobody to ask it is refused.
//!
//! ## Always-on safety floors
//!
//! - **Outside-project floor** (#218): an Edit or Write outside
//!   `project_root` is refused in both modes. In Auto this module says to ask,
//!   but the call is validated before anyone is, and `safe_resolve_path` refuses
//!   the path. Temp dirs (`/tmp`, `$TMPDIR`, `/var/folders/*/T`) and
//!   `~/.cache/koda` are exempt (#560, #1236). A command's paths aren't
//!   checked: the kernel sandbox decides what it can write, as in Codex.
//! - **The notes vault:** an Edit or Write there asks in Auto, and the tool
//!   writes there only once approved. A "this thread" answer is Codex's
//!   `grant_root`: one key for the vault ([`crate::trust::notes_vault_key`]) covering
//!   every later edit there (its `.git` aside), which also lets the
//!   thread's Auto commands write there
//!   ([`crate::sandbox::with_writable_vault`]).
//! - **No sandbox on this machine** (#860): every command and change
//!   asks first in Auto, as Claude Code asks with its sandbox off, and Plan
//!   refuses commands it can't contain.
//!
//! ## Child trust derivation
//!
//! Sub-agents never widen their parent's trust.
//! [`derive_child_trust()`](crate::trust::derive_child_trust) is the single,
//! authoritative way to compute child trust across all sub-agent dispatch
//! paths. See its rustdoc for why `parent_runtime` (the live atomic) and not
//! `parent_config.trust` (the startup value) is the first argument.
//!
//! ## Design principle
//!
//! The sandbox is the safety boundary, not the approval prompt. Auto trusts
//! the agent for work the sandbox contains and asks for what it can't:
//! leaving it, destructive commands, the notes vault. Plan is
//! enforced at the syscall level (a kernel read-only sandbox), strictly
//! stronger than denylisting `Write`/`Edit`. Credential dirs are always
//! blocked regardless of mode.

// `classify_bash_command` no longer imported here — `BashTool::classify`
// owns Bash's per-call effect resolution (#1265 PR-9 cleanup).
use crate::tools::ToolEffect;
use path_clean::PathClean;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

// ── TrustMode ─────────────────────────────────────────────

/// The trust mode, defined once in the protocol crate and used by the
/// engine, the config file and the wire alike.
pub use koda_protocol::state::TrustMode;

/// What the model reads in place of a tool's result when Plan refuses the
/// call: the protocol's [`koda_protocol::item::PLAN_BLOCKED_MESSAGE`].
pub use koda_protocol::item::PLAN_BLOCKED_MESSAGE;

// ── Child trust derivation (#1022 B19) ──────────────────────

/// The single, authoritative way to compute a child agent's trust mode.
///
/// **Trust never widens**: this helper is the *only*
/// way fork, named, and bg sub-agent dispatch paths derive child
/// trust. Three call sites converging on one function ensures the
/// invariant cannot drift between paths.
///
/// # `parent_runtime` MUST be the runtime mode
///
/// **#1022 B19**: pre-fix, `sub_agent_dispatch` clamped against
/// `parent_config.trust` — the *startup* value of the trust mode.
/// `cycle_trust`/`set_trust` mutate the `SharedTrustMode` atomic but
/// **never** the `KodaConfig.trust` field. So a user who started in
/// `Auto` and hit `/safe` would still get sub-agents clamped against
/// the stale `Auto`, allowing the child to run with broader
/// privileges than the parent's *current* mode. Real escalation.
///
/// The runtime trust mode is the `mode: TrustMode` parameter
/// threaded through `execute_one_tool` → `execute_sub_agent`. That
/// value is read from the `SharedTrustMode` atomic at the start of
/// each turn and is the only source of truth for "what trust level
/// is this turn running at".
///
/// Passing `parent_config.trust` here is the antipattern this helper
/// exists to prevent.
///
/// # `declared` is the child's own declaration
///
/// For named sub-agents this is `cfg.trust` loaded from the agent's
/// JSON. For `fork` (which has no separate declaration) the call
/// site passes `parent_runtime` again — the helper then collapses
/// to identity, but the symmetry across all three paths is what
/// makes the invariant easy to audit.
///
/// # Examples
///
/// ```
/// use koda_core::trust::{derive_child_trust, TrustMode};
///
/// // Named child declares Auto, parent runtime is Plan → child
/// // clamps down to Plan (declared narrows toward parent).
/// assert_eq!(
///     derive_child_trust(TrustMode::Plan, TrustMode::Auto),
///     TrustMode::Plan,
/// );
///
/// // Named child declares Plan, parent runtime is Auto → child
/// // stays Plan (declared is already stricter).
/// assert_eq!(
///     derive_child_trust(TrustMode::Auto, TrustMode::Plan),
///     TrustMode::Plan,
/// );
///
/// // Fork case: declared = parent_runtime → identity.
/// assert_eq!(
///     derive_child_trust(TrustMode::Auto, TrustMode::Auto),
///     TrustMode::Auto,
/// );
/// ```
pub fn derive_child_trust(parent_runtime: TrustMode, declared: TrustMode) -> TrustMode {
    // Implementation is `clamp` — the named function exists to make
    // "trust derivation" greppable and to carry the documentation
    // about which `parent` to pass. **Do not inline back into
    // `TrustMode::clamp` at call sites** — that re-opens the door
    // for `parent_config.trust` to creep back in.
    TrustMode::clamp(parent_runtime, declared)
}

// ── Shared trust state ────────────────────────────────────

/// Thread-safe shared trust mode, readable from prompt formatter and input handlers.
pub type SharedTrustMode = Arc<AtomicU8>;

/// Create a new atomic shared trust mode initialized to `mode`.
pub fn new_shared_trust(mode: TrustMode) -> SharedTrustMode {
    Arc::new(AtomicU8::new(mode as u8))
}

/// Read the current trust mode from shared state.
pub fn read_trust(shared: &SharedTrustMode) -> TrustMode {
    TrustMode::from(shared.load(Ordering::Relaxed))
}

/// Atomically set the trust mode.
pub fn set_trust(shared: &SharedTrustMode, mode: TrustMode) {
    shared.store(mode as u8, Ordering::Relaxed);
}

/// Switch to the other trust mode (Auto ↔ Plan) and return it.
pub fn cycle_trust(shared: &SharedTrustMode) -> TrustMode {
    let current = read_trust(shared);
    let next = current.next();
    set_trust(shared, next);
    next
}

/// The mode a background agent's tool calls run in: the stricter of its own
/// trust and its thread's mode now.
///
/// A background agent outlives the turn that started it, so the thread's
/// mode can change under it. Its own trust is its declared trust clamped to
/// the mode of the turn that started it (or continued it), and it never
/// widens; the thread's mode is read at each call's approval gate. So a
/// switch to Plan reaches a running agent at its next call, and a switch
/// back to Auto gives it back no more than it started with.
///
/// This departs from Codex, whose child keeps the approval policy and
/// sandbox it was spawned with (`agent/child_config.rs`), and follows
/// Claude Code, whose agent-team teammates run in the lead's current mode.
/// It only ever narrows: someone who switches to Plan expects nothing in
/// the thread to write from then on, background agents included.
#[derive(Debug, Clone)]
pub struct FollowedMode {
    own: SharedTrustMode,
    thread: Option<SharedTrustMode>,
}

impl FollowedMode {
    /// `own` until set otherwise, under `thread`'s mode when there is one.
    pub fn new(own: TrustMode, thread: Option<SharedTrustMode>) -> Self {
        Self {
            own: new_shared_trust(own),
            thread,
        }
    }

    /// The mode a call that starts now runs in.
    pub fn now(&self) -> TrustMode {
        let own = read_trust(&self.own);
        match &self.thread {
            Some(thread) => TrustMode::clamp(read_trust(thread), own),
            None => own,
        }
    }

    /// The agent's own trust, as a run of it starts: its declared trust
    /// clamped to the mode it was started or continued in.
    pub fn set_own(&self, mode: TrustMode) {
        set_trust(&self.own, mode);
    }
}

// ── Tool Approval Decision ──────────────────────────────────

/// What the trust system decides for a given tool call.
///
/// Returned by [`check_tool`], for the main agent and sub-agents alike.
/// The engine dispatch loop maps each variant to a concrete action:
///
/// - [`AutoApprove`](Self::AutoApprove) — dispatch the tool immediately.
/// - [`NeedsConfirmation`](Self::NeedsConfirmation) — in the TUI, surface
///   an approval prompt; in headless mode, reject with a structural
///   `RejectAuto` event so the model knows no human is in the loop.
/// - [`Blocked`](Self::Blocked) — refuse outright; the tool result
///   carries an error explaining which floor or matrix cell tripped.
#[derive(Debug, Clone, PartialEq)]
pub enum ToolApproval {
    /// Execute without asking.
    AutoApprove,
    /// Ask the person; for a sub-agent, in the main thread.
    NeedsConfirmation,
    /// Blocked. Reasons include:
    /// - Plan trust mode (denies all non-read effects)
    /// - Delegation scope violation (sub-agent trying to use a tool
    ///   not in its `allowed_tools`)
    Blocked,
}

/// Decide whether a tool call should be auto-approved, confirmed, or blocked.
///
/// **Top-level (interactive) decision matrix**, as Codex decides from its
/// sandbox:
///
/// | ToolEffect     | Plan                       | Auto          |
/// |----------------|----------------------------|---------------|
/// | ReadOnly       | ✅ auto                     | ✅ auto        |
/// | A shell command| ✅ auto, read-only sandbox  | ✅ auto        |
/// | RemoteAction   | ❌ block                    | ✅ auto        |
/// | LocalMutation  | ❌ block                    | ✅ auto        |
/// | Destructive    | ❌ block                    | ⚠️ confirm     |
///
/// A shell command in Plan (`Bash`, `Monitor`) runs in Plan's read-only
/// kernel sandbox ([`crate::sandbox`]), so it needs no verdict of its own,
/// as in Codex's read-only mode; with no sandbox to hold it, it is refused.
///
/// `Auto × Destructive` confirms (changed in #1251 — was auto pre-#1251).
/// The sandbox can't undo an `rm -rf` or `git reset --hard` on a tracked
/// file inside the project root, so Auto keeps the prompt as a
/// deliberate speed-bump for ops that would otherwise be irreversible.
///
/// Additional hardcoded floors:
/// - Writes outside project root → NeedsConfirmation (even in Auto) (#218)
/// - Writes to Koda's settings, `.git`, `.koda/agents` or `.koda/skills`
///   → NeedsConfirmation
/// - Sandbox backend unavailable → Auto downgrades mutating/destructive
///   ops to NeedsConfirmation (#860)
pub fn check_tool(
    tool_name: &str,
    args: &serde_json::Value,
    mode: TrustMode,
    project_root: Option<&Path>,
) -> ToolApproval {
    check_tool_inner(tool_name, args, mode, project_root, None, None)
}

/// [`check_tool`], classifying with `registry`'s catalog, which knows the
/// connected MCP servers: a tool its server marks `readOnlyHint` counts as
/// read-only, so Plan runs it. [`check_tool`] uses a
/// catalog without MCP servers, where every MCP tool counts as a remote
/// action. The registry's notes vault counts too: a Write or Edit there asks,
/// as one outside the project does, but a "this thread" answer covers the
/// whole vault ([`thread_allow_keys`]).
pub fn check_tool_with_registry(
    tool_name: &str,
    args: &serde_json::Value,
    mode: TrustMode,
    project_root: Option<&Path>,
    registry: &crate::tools::ToolRegistry,
) -> ToolApproval {
    let vault = registry.notes_vault();
    check_tool_inner(
        tool_name,
        args,
        mode,
        project_root,
        vault.as_deref(),
        Some(registry),
    )
}

/// Shared implementation of [`check_tool`] and [`check_tool_with_registry`].
fn check_tool_inner(
    tool_name: &str,
    args: &serde_json::Value,
    mode: TrustMode,
    project_root: Option<&Path>,
    notes_vault: Option<&Path>,
    registry: Option<&crate::tools::ToolRegistry>,
) -> ToolApproval {
    let effect = resolve_tool_effect_inner(tool_name, args, registry);

    // A scheduled job isn't an edit: in any mode it is made if the user asked
    // for it, which the caller finds out, and asked about if not. Its runs
    // have the thread's mode.
    if tool_name == crate::tools::jobs::NAME && crate::tools::jobs::changes(args) {
        return ToolApproval::NeedsConfirmation;
    }
    // Nor is a message to another thread: the caller finds out whether it may
    // go without asking.
    if crate::tools::thread_messages::sends(tool_name) {
        return ToolApproval::NeedsConfirmation;
    }

    // Read-only tools always auto-approve in every mode and context
    if effect == ToolEffect::ReadOnly {
        return ToolApproval::AutoApprove;
    }

    // Plan mode: a shell command runs in the read-only sandbox, which
    // refuses its writes, as Codex's read-only mode runs commands; a
    // dangerous one, or one asking to leave the sandbox (Destructive), is
    // refused, and so is any command with no sandbox to hold it. Edits are
    // refused. A page from a site that isn't a preapproved documentation
    // site asks first, as in Claude Code: reading the web is part of
    // planning.
    if mode == TrustMode::Plan {
        if matches!(tool_name, "Bash" | "Monitor") {
            let contained = effect != ToolEffect::Destructive && crate::sandbox::is_available();
            return if contained {
                ToolApproval::AutoApprove
            } else {
                ToolApproval::Blocked
            };
        }
        if tool_name == "WebFetch" {
            return ToolApproval::NeedsConfirmation;
        }
        return ToolApproval::Blocked;
    }

    // A file tool aimed outside the project asks (#218), and so does one
    // aimed into the notes vault. A command's paths aren't read: the kernel
    // sandbox decides what it can write, as in Codex, and a forced `rm` asks
    // wherever it points.
    if let Some(root) = project_root
        && edit_target(tool_name, args, root, notes_vault) != EditTarget::Free
    {
        return ToolApproval::NeedsConfirmation;
    }

    // Apply the ToolEffect × TrustMode × Context matrix
    match mode {
        TrustMode::Plan => unreachable!(), // handled above
        TrustMode::Auto => match effect {
            ToolEffect::ReadOnly => ToolApproval::AutoApprove,
            ToolEffect::Destructive => {
                // #1250: Destructive operations always require human consent,
                // even in Auto mode. The user said YOLO for normal work, not
                // for `rm -rf /`. For sub-agents this becomes Blocked below.
                ToolApproval::NeedsConfirmation
            }
            // An MCP tool runs outside the sandbox, so one that may reach
            // anything asks, as Codex asks unless its server marks it
            // read-only, or non-destructive and closed-world
            // (`requires_mcp_tool_approval`).
            ToolEffect::RemoteAction if crate::mcp::is_mcp_tool_name(tool_name) => {
                ToolApproval::NeedsConfirmation
            }
            // A page off the documentation list asks, as Claude Code's
            // WebFetch asks for a new site in its default and acceptEdits
            // modes; its auto mode has a classifier decide, which Koda's
            // Auto hasn't, so Koda asks there too: the URL itself can carry
            // data out, and WebFetch runs in Koda's process, outside the
            // sandbox and its proxy, which asks for the same host from
            // `curl`. "This thread" covers the site, where Claude Code
            // remembers it for the project. The model can't put
            // anything into an address a search returned or the user typed,
            // so those don't ask.
            ToolEffect::RemoteAction if tool_name == "WebFetch" => {
                let known = registry
                    .zip(args["url"].as_str())
                    .is_some_and(|(registry, url)| registry.known_addresses().contains(url));
                if known {
                    ToolApproval::AutoApprove
                } else {
                    ToolApproval::NeedsConfirmation
                }
            }
            ToolEffect::RemoteAction | ToolEffect::LocalMutation => {
                // Safety net: if the kernel sandbox is unavailable, Auto mode
                // loses its perimeter. Downgrade mutating ops to
                // NeedsConfirmation so the user still gets a prompt (#860).
                if crate::sandbox::is_available() {
                    ToolApproval::AutoApprove
                } else {
                    ToolApproval::NeedsConfirmation
                }
            }
        },
    }
}

/// Resolve the effective [`ToolEffect`] for a tool call.
///
/// For Bash, refines the generic `LocalMutation` classification by
/// parsing the actual command string.
///
/// For MCP tools, falls back to `RemoteAction` unless a ToolRegistry
/// is provided via [`resolve_tool_effect_with_registry`].
///
/// Typically called immediately before [`check_tool`] in the engine
/// dispatch loop — the
/// resolved effect is the matrix row, the trust mode is the matrix
/// column.
pub fn resolve_tool_effect(tool_name: &str, args: &serde_json::Value) -> ToolEffect {
    resolve_tool_effect_inner(tool_name, args, None)
}

/// Like [`resolve_tool_effect`] but uses the ToolRegistry for MCP-aware
/// classification (#662).
pub fn resolve_tool_effect_with_registry(
    tool_name: &str,
    args: &serde_json::Value,
    registry: &crate::tools::ToolRegistry,
) -> ToolEffect {
    resolve_tool_effect_inner(tool_name, args, Some(registry))
}

fn resolve_tool_effect_inner(
    tool_name: &str,
    args: &serde_json::Value,
    registry: Option<&crate::tools::ToolRegistry>,
) -> ToolEffect {
    // Single-source-of-truth dispatch (#1265 PR-9): every tool's
    // per-call classification lives on its `Tool` impl, accessed
    // via the catalog's `classify_call`. The MCP-aware variant
    // here uses the registry's catalog (which carries the manager)
    // when available; otherwise it falls back to the process-wide
    // default catalog (no MCP context, but built-ins classify the
    // same).
    //
    // Pre-#1265 this function had a hand-rolled Bash special-case
    // and a MCP-vs-built-in dispatch ladder. Both are now unnecessary
    // because `BashTool::classify(args)` examines the command string
    // and MCP routing lives in the catalog.
    match registry {
        Some(reg) => reg.catalog().classify_call(tool_name, args),
        None => crate::tools::ToolCatalog::default_static().classify_call(tool_name, args),
    }
}

/// Where a Write or Edit lands, as the approval rules see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EditTarget {
    /// Not a file edit, or one in the project or a temp directory: the
    /// mode decides.
    Free,
    /// Somewhere that asks every time: Koda's settings, `.git`, agents and
    /// skills, the notes vault's `.git`, anywhere else outside the project
    /// (#218), where the tool then refuses it.
    AsksEveryTime,
    /// The notes vault, outside its `.git`: asks, and a "this thread"
    /// answer covers the whole vault, the folder held here (resolved).
    NotesVault(std::path::PathBuf),
}

/// Where a Write or Edit of `tool_name` with `args` lands
/// ([`EditTarget`]). Temp directories (`/tmp`, `$TMPDIR`) are free
/// (#560).
pub(crate) fn edit_target(
    tool_name: &str,
    args: &serde_json::Value,
    project_root: &Path,
    notes_vault: Option<&Path>,
) -> EditTarget {
    let Some(resolved) = file_tool_target(tool_name, args, project_root) else {
        return EditTarget::Free;
    };
    // Koda's own settings ask even inside the project (a thread started in
    // `~`): a change there decides what the next thread runs.
    if koda_sandbox::is_koda_config(&resolved) {
        return EditTarget::AsksEveryTime;
    }
    let root = resolve_through_links(project_root);
    // So do credentials where the project holds them, as the sandbox keeps
    // commands from changing them there. In a thread on `~/.ssh` itself they
    // are the project.
    if koda_sandbox::is_credential_in(&resolved, &root) {
        return EditTarget::AsksEveryTime;
    }
    // What the kernel sandbox keeps read-only inside the project asks too,
    // as Codex's patches do for `.git` and `.codex`: git runs hooks and
    // `config` programs outside the sandbox, and agents and skills decide
    // what the next thread runs.
    // In a repository further down the sandbox closes only its hooks and
    // `config`; a file tool has no business in the rest either.
    let in_git_of = |folder: &Path| {
        resolved
            .strip_prefix(folder)
            .is_ok_and(|below| below.iter().any(|name| name.eq_ignore_ascii_case(".git")))
    };
    let protected = in_git_of(&root)
        || koda_sandbox::protected_folders::protected_paths(&root)
            .iter()
            .any(|folder| resolved.starts_with(folder));
    if protected {
        return EditTarget::AsksEveryTime;
    }
    if let Some(vault) = vault_holding(&resolved, &root, notes_vault) {
        // The vault's `.git` is the project `.git`'s case: hooks and config
        // programs run outside the sandbox, so it asks every time.
        // So do agents and skills kept there behind links, as in the project.
        let linked = koda_sandbox::protected_folders::linked_paths(&vault);
        return if in_git_of(&vault) || linked.iter().any(|folder| resolved.starts_with(folder)) {
            EditTarget::AsksEveryTime
        } else {
            EditTarget::NotesVault(vault)
        };
    }
    let outside = !resolved.starts_with(&root);
    if !outside || crate::scratch_path::is_safe_external_path(&resolved) {
        EditTarget::Free
    } else {
        EditTarget::AsksEveryTime
    }
}

/// Where a Write or Edit really lands when a link leads it to a place that asks:
/// the approval would name the link, and not what is written.
pub(crate) fn protected_behind_a_link(
    tool_name: &str,
    args: &serde_json::Value,
    project_root: &Path,
    notes_vault: Option<&Path>,
) -> Option<std::path::PathBuf> {
    let named = project_root.join(crate::tools::path_arg(args)?).clean();
    let lands = file_tool_target(tool_name, args, project_root)?;
    // The project's own folder may be reached through a link, as `/var` is.
    let root = resolve_through_links(project_root);
    let plain = match named.strip_prefix(project_root) {
        Ok(within) => root.join(within) == lands,
        Err(_) => named == lands,
    };
    let asks = edit_target(tool_name, args, project_root, notes_vault);
    (!plain && !matches!(asks, EditTarget::Free)).then_some(lands)
}

/// The notes vault's folder, resolved, when `path` (resolved with
/// [`resolve_through_links`]) is in it and the vault's rules apply there.
/// They don't where the project is the vault or a folder in it: a thread
/// started in the vault works on it as its project. They do where the
/// project holds the vault (a thread started in `~`).
pub(crate) fn vault_holding(
    path: &Path,
    project_root: &Path,
    notes_vault: Option<&Path>,
) -> Option<std::path::PathBuf> {
    let vault = resolve_through_links(notes_vault?);
    let in_project = path.starts_with(project_root) && project_root.starts_with(&vault);
    (path.starts_with(&vault) && !in_project).then_some(vault)
}

/// The folder a "this thread" answer to a Write or Edit of `tool_name`
/// would cover: the notes vault, when the call edits a file there (outside
/// its `.git`), as Codex's file-change approval carries a `grant_root`.
pub fn grant_root(
    tool_name: &str,
    args: &serde_json::Value,
    project_root: &Path,
    notes_vault: Option<&Path>,
) -> Option<std::path::PathBuf> {
    match edit_target(tool_name, args, project_root, notes_vault) {
        EditTarget::NotesVault(vault) => Some(vault),
        _ => None,
    }
}

/// The thread key that allows writing anywhere in the notes vault at
/// `vault`: what a "this thread" answer to an edit there adds, and what
/// widens the thread's Bash sandbox to the vault.
pub fn notes_vault_key(vault: &Path) -> String {
    format!("{VAULT_KEY}{}", resolve_through_links(vault).display())
}

/// The start of the thread key that allows writing in the notes vault.
const VAULT_KEY: &str = "NotesVault\0";

/// The file a Write or Edit targets, resolved with [`resolve_through_links`].
fn file_tool_target(
    tool_name: &str,
    args: &serde_json::Value,
    project_root: &Path,
) -> Option<std::path::PathBuf> {
    if !matches!(tool_name, "Write" | "Edit") {
        return None;
    }
    let requested = Path::new(crate::tools::path_arg(args)?);
    Some(resolve_through_links(&project_root.join(requested)))
}

/// `path` with its deepest existing ancestor canonicalized (symlinks, macOS
/// /var → /private/var) and the rest appended, so a path resolves the same
/// before and after the file or its directories are created.
pub(crate) fn resolve_through_links(path: &Path) -> std::path::PathBuf {
    let clean = path.clean();
    let mut base = clean.as_path();
    let mut rest = Vec::new();
    loop {
        if let Ok(canon) = base.canonicalize() {
            return rest.iter().rev().fold(canon, |path, part| path.join(part));
        }
        match (base.file_name(), base.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                base = parent;
            }
            _ => return clean,
        }
    }
}

// ── Allow for this thread ────────────────────────────────

/// What the user allowed "for this thread" at an approval prompt.
///
/// As Codex's `ApprovedForSession`, an allow is held in memory for one
/// thread and never written down; what is kept for good is per repository
/// ([`crate::saved_commands`]). It doesn't add a
/// second gating mechanism beside [`TrustMode`]; it only remembers a yes the
/// mode asked for. A clone shares the set, so the main agent and every
/// sub-agent, background ones included, read and add to one set, as Claude
/// Code applies a sub-agent's "allow for thread" to the whole thread.
#[derive(Debug, Default, Clone)]
pub struct ThreadAllows(
    std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    std::sync::Arc<std::sync::Mutex<Requests>>,
);

/// What [`ThreadAllows::sent_back`] goes by.
#[derive(Debug, Default)]
struct Requests {
    /// The last request to leave the sandbox was sent back.
    sent_back: bool,
    /// Commands that ran inside the sandbox, the newest last.
    ran_inside: std::collections::VecDeque<String>,
}

/// How many commands that ran inside are remembered.
const MAX_RAN_INSIDE: usize = 100;

impl ThreadAllows {
    /// Whether every one of `wanted` (from [`thread_allow_keys`]) was
    /// allowed.
    pub fn contains(&self, wanted: &[String]) -> bool {
        self.0
            .lock()
            .is_ok_and(|keys| wanted.iter().all(|key| keys.contains(key)))
    }

    /// Allow `keys` for the rest of the thread.
    pub fn insert(&self, keys: Vec<String>) {
        if let Ok(mut allowed) = self.0.lock() {
            allowed.extend(keys);
        }
    }

    /// Whether a "yes for the thread" covers this call: the same keys, or,
    /// for a command asking to leave the sandbox, an allowed
    /// [`ThreadCommand`] for each command in it, as Codex and Claude Code
    /// check every part of a joined command. A command dangerous in itself
    /// (`git push --force` under an allowed `git push`) is never covered.
    pub fn covers(
        &self,
        tool_name: &str,
        args: &serde_json::Value,
        effect: ToolEffect,
        project_root: &Path,
        notes_vault: Option<&Path>,
    ) -> bool {
        if tool_name != "Bash" || !crate::tools::shell::wants_outside_sandbox(args) {
            return thread_allow_keys(tool_name, args, effect, project_root, notes_vault)
                .is_some_and(|keys| self.contains(&keys));
        }
        if always_asks(args) {
            return false;
        }
        let Some(placed) = args
            .get("command")
            .and_then(|v| v.as_str())
            .and_then(|command| placed_commands(command, project_root))
        else {
            return false;
        };
        let Ok(keys) = self.0.lock() else {
            return false;
        };
        let scope = placed.scope();
        let start = ThreadCommand::Prefix(Vec::new()).key(&scope);
        let repository = placed.repository.as_deref();
        placed.commands.iter().all(|argv| {
            keys.contains(&ThreadCommand::Exact(argv.clone()).key(&scope))
                || keys
                    .iter()
                    .filter_map(|key| key.strip_prefix(&start))
                    .any(|prefix| {
                        let words: Vec<String> = prefix.split('\0').map(String::from).collect();
                        crate::saved_commands::start_covers(&words, argv, repository)
                    })
                || repository.is_some_and(|at| crate::saved_commands::covers(at, argv))
        })
    }

    /// A command that ran inside the sandbox: asking to run it outside is
    /// then a real need ([`Self::sent_back`]).
    pub(crate) fn ran_inside(&self, command: &str) {
        if let Ok(mut requests) = self.1.lock() {
            if requests.ran_inside.len() >= MAX_RAN_INSIDE {
                requests.ran_inside.pop_front();
            }
            requests.ran_inside.push_back(command.trim().to_string());
        }
    }

    /// What to answer the model instead of asking the user, for a command
    /// that asks to leave the sandbox with parts that needn't
    /// ([`koda_command::reading::sent_back`]). Never twice in a row, so a
    /// part that did fail inside, or can't be cut off, still gets asked
    /// about; nor for a command that already ran inside.
    pub(crate) fn sent_back(&self, command: &str) -> Option<String> {
        let mut requests = self.1.lock().ok()?;
        let again = std::mem::take(&mut requests.sent_back);
        if again || requests.ran_inside.iter().any(|ran| ran == command.trim()) {
            return None;
        }
        let parts = koda_command::reading::sent_back(command)?;
        requests.sent_back = true;
        drop(requests);
        let list = |parts: &[String]| -> String {
            parts.iter().map(|part| format!("\n- {part}")).collect()
        };
        let mut hint = format!(
            "Not run, and the user wasn't asked: these parts only read, and work inside the \
             sandbox. Run them with Bash without outside_sandbox:{}",
            list(&parts.inside)
        );
        if parts.outside.is_empty() {
            hint.push_str(
                "\nNothing else is left to ask for. (gh works inside: the user is asked about \
                 its address the first time.)",
            );
        } else {
            hint.push_str(&format!(
                "\nThen ask to run only the rest outside, one purpose at a time, each with a question \
                 for the user in plain words, and with variables written out:{}",
                list(&parts.outside)
            ));
        }
        if !parts.before.is_empty() {
            hint.push_str(&format!(
                "\nEach call starts in the thread's folder with no variables set, so repeat what a \
                 part needs before it:{}",
                list(&parts.before)
            ));
        }
        hint.push_str(
            "\nIf a part fails inside because of the sandbox, ask to run that same command outside: \
             the user is then asked.",
        );
        Some(hint)
    }
}

/// The start of a thread key that allows a command prefix.
const PREFIX_KEY: &str = "Bash-prefix\0";

/// The start of a thread key that allows one command, word for word.
const EXACT_KEY: &str = "Bash-exact\0";

/// Prefixes too broad to allow, as Codex refuses to suggest them
/// (`BANNED_PREFIX_SUGGESTIONS`, `codex-rs/core/src/exec_policy.rs`): each
/// would run any program or script, or (`rm`) remove anything. Codex's
/// whole list, its Windows shells included (`pwsh` runs on macOS and
/// Linux too), plus `xargs`, `csh` and `tcsh`.
const BANNED_PREFIXES: &[&[&str]] = &[
    &["bash"],
    &["bash", "-c"],
    &["bash", "-lc"],
    &["sh"],
    &["sh", "-c"],
    &["sh", "-lc"],
    &["zsh"],
    &["zsh", "-c"],
    &["zsh", "-lc"],
    &["dash"],
    &["dash", "-c"],
    &["fish"],
    &["fish", "-c"],
    &["ksh"],
    &["ksh", "-c"],
    &["/bin/bash"],
    &["/bin/bash", "-c"],
    &["/bin/bash", "-lc"],
    &["/bin/sh"],
    &["/bin/sh", "-c"],
    &["/bin/sh", "-lc"],
    &["/bin/zsh"],
    &["/bin/zsh", "-c"],
    &["/bin/zsh", "-lc"],
    &["csh"],
    &["csh", "-c"],
    &["tcsh"],
    &["tcsh", "-c"],
    &["env"],
    &["git"],
    &["sudo"],
    &["xargs"],
    &["node"],
    &["node", "-e"],
    &["nodejs"],
    &["nodejs", "-e"],
    &["deno"],
    &["deno", "eval"],
    &["bun"],
    &["bun", "-e"],
    &["bun", "run"],
    &["npm", "run"],
    &["pnpm", "run"],
    &["yarn", "run"],
    &["python"],
    &["python", "-"],
    &["python", "-c"],
    &["python3"],
    &["python3", "-"],
    &["python3", "-c"],
    &["pythonw"],
    &["py"],
    &["py", "-3"],
    &["pyw"],
    &["pypy"],
    &["pypy3"],
    &["perl"],
    &["perl", "-e"],
    &["php"],
    &["php", "-r"],
    &["ruby"],
    &["ruby", "-e"],
    &["lua"],
    &["lua", "-e"],
    &["julia"],
    &["julia", "-e"],
    &["Rscript"],
    &["osascript"],
    &["rm"],
    &["cmd"],
    &["cmd", "/c"],
    &["cmd", "/k"],
    &["cmd.exe"],
    &["cmd.exe", "/c"],
    &["cmd.exe", "/k"],
    &["powershell"],
    &["powershell", "-Command"],
    &["powershell", "-EncodedCommand"],
    &["powershell", "-File"],
    &["powershell", "-c"],
    &["powershell.exe"],
    &["powershell.exe", "-Command"],
    &["powershell.exe", "-EncodedCommand"],
    &["powershell.exe", "-File"],
    &["powershell.exe", "-c"],
    &["pwsh"],
    &["pwsh", "-Command"],
    &["pwsh", "-EncodedCommand"],
    &["pwsh", "-File"],
    &["pwsh", "-c"],
    &["pwsh", "-e"],
    &["pwsh", "-ec"],
    &["pwsh", "-f"],
];

/// First words that make no plain command: they start or go on with a
/// control structure, run the words after them, or change the shell, so that
/// a command after them isn't the one that was allowed (`export PATH=…`,
/// `alias git=…`). Codex's parser refuses them too, or most of them.
const NOT_PLAIN: &[&str] = &[
    "!",
    ".",
    "alias",
    "bind",
    "builtin",
    "case",
    "command",
    "compgen",
    "complete",
    "compopt",
    "coproc",
    "declare",
    "do",
    "done",
    "elif",
    "else",
    "enable",
    "esac",
    "eval",
    "exec",
    "export",
    "fc",
    "fi",
    "for",
    "function",
    "getopts",
    "hash",
    "if",
    "in",
    "jobs",
    "let",
    "local",
    "mapfile",
    "read",
    "readarray",
    "readonly",
    "select",
    "set",
    "shopt",
    "source",
    "then",
    "time",
    "trap",
    "typeset",
    "ulimit",
    "umask",
    "unalias",
    "unset",
    "until",
    "wait",
    "while",
];

/// What changes the folder the commands after it run in.
const CHANGES_FOLDER: &[&str] = &["cd", "chdir", "popd", "pushd"];

/// One of a line's [`plain_commands`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct Plain {
    words: Vec<String>,
    /// It gets what the one before it prints.
    piped: bool,
}

/// The commands in `command`, each as its words, when it is plain commands
/// joined by `&&`, `||`, `;`, `|` or line breaks, and their words are what
/// they look like: no redirection, substitution, variable assignment,
/// control structure, comment, wildcard or `~`.
///
/// A `cd` joined to other commands makes it none as well, as Claude Code
/// asks about `cd` with `git`: the same words do something else in another
/// folder. Only a `cd` to `project_root`, where commands run anyway, is
/// fine, and is left out.
///
/// Codex's rule (`try_parse_word_only_commands_sequence`,
/// `codex-rs/shell-command/src/bash.rs`): what stands in quotes is text, so a
/// commit message may hold `<`, `;` or a line break. In double quotes a `$`
/// or a backtick still counts, since the shell expands it there. Unlike
/// Codex, `\"` and `\\` may stand in double quotes; `shlex` reads them as the
/// shell does.
fn plain_commands(command: &str, project_root: &Path) -> Option<Vec<Plain>> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut piped = false;
    let mut chars = command.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '\'' => {
                chars.find(|&(_, c)| c == '\'')?;
            }
            '"' => loop {
                match chars.next()?.1 {
                    '"' => break,
                    '$' | '`' => return None,
                    // `\"` doesn't end the string. An escaped `$`, backtick
                    // or line break is refused like a bare one.
                    '\\' if matches!(chars.next()?.1, '$' | '`' | '\n') => return None,
                    _ => {}
                }
            },
            '&' | '|' | ';' | '\n' => {
                let doubled = "&|".contains(c) && chars.next_if(|&(_, next)| next == c).is_some();
                if c == '&' && !doubled {
                    return None; // runs in the background
                }
                parts.push((command.get(start..at)?, piped));
                piped = c == '|' && !doubled;
                start = at + 1 + usize::from(doubled);
            }
            c if "<>`$(){}\\#*?[]~^".contains(c) => return None,
            _ => {}
        }
    }
    parts.push((command.get(start..)?, piped));
    let mut commands: Vec<Plain> = Vec::new();
    for (part, piped) in parts {
        let words = shlex::split(part)?;
        let Some(first) = words.first() else {
            continue; // a blank line, or nothing after the last `;`
        };
        // `test -v 'a[$(…)]'` runs what is in the brackets.
        let sets_variable = first.contains('=')
            || (matches!(first.as_str(), "printf" | "test")
                && words.iter().any(|word| word.starts_with("-v")));
        if sets_variable || NOT_PLAIN.contains(&first.as_str()) {
            return None;
        }
        commands.push(Plain { words, piped });
    }
    if commands.len() > 1 {
        commands.retain(|Plain { words, .. }| {
            !matches!(&words[..], [cd, dir] if cd == "cd" && project_root.join(dir) == project_root)
        });
        if commands
            .iter()
            .any(|command| CHANGES_FOLDER.contains(&command.words[0].as_str()))
        {
            return None;
        }
    }
    (!commands.is_empty()).then_some(commands)
}

/// One command a yes for the thread covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadCommand {
    /// Every command that starts with these words.
    Prefix(Vec<String>),
    /// This command, word for word.
    Exact(Vec<String>),
}

impl ThreadCommand {
    /// What [`ThreadAllows`] remembers it by, for commands run in `scope`.
    fn key(&self, scope: &str) -> String {
        match self {
            Self::Prefix(words) => format!("{PREFIX_KEY}{scope}\u{1}{}", words.join("\0")),
            Self::Exact(words) => format!("{EXACT_KEY}{scope}\u{1}{}", words.join("\0")),
        }
    }

    /// The rule that keeps it for good ([`crate::saved_commands`]).
    pub(crate) fn rule(&self) -> Option<String> {
        match self {
            Self::Prefix(words) => crate::saved_commands::rule(words, true),
            Self::Exact(words) => crate::saved_commands::rule(words, false),
        }
    }

    /// How a prompt names it: `git commit …`, `git status --short`.
    pub fn shown(&self) -> String {
        let join = |words: &[String]| {
            shlex::try_join(words.iter().map(String::as_str)).unwrap_or_else(|_| words.join(" "))
        };
        match self {
            Self::Prefix(words) => format!("{} \u{2026}", join(words)),
            Self::Exact(words) => join(words),
        }
    }
}

/// Whether `prefix` is too broad to allow ([`BANNED_PREFIXES`]), however its
/// program is written: `/usr/bin/python3.12` and `PYTHON` are `python`.
fn is_banned(prefix: &[String]) -> bool {
    let Some((program, rest)) = prefix.split_first() else {
        return true;
    };
    let name = program.rsplit('/').next().unwrap_or(program);
    let unversioned = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    BANNED_PREFIXES.iter().any(|banned| {
        banned.split_first().is_some_and(|(first, others)| {
            // Whatever its case: macOS finds `SH` too.
            [program, name, unversioned]
                .iter()
                .any(|program| first.eq_ignore_ascii_case(program))
                && rest == others
        })
    })
}

/// Whether the command would be dangerous inside the sandbox too.
fn is_dangerous_in_itself(args: &serde_json::Value) -> bool {
    let mut inside = args.clone();
    inside["outside_sandbox"] = serde_json::Value::Bool(false);
    resolve_tool_effect("Bash", &inside) == ToolEffect::Destructive
}

/// The longest entry a prompt has room for on a row of 80 columns, behind
/// the other keys.
const MAX_SHOWN: usize = 56;

/// How many commands one yes covers at most, as in Claude Code.
const MAX_THREAD_COMMANDS: usize = 5;

/// What stages and commits, by its prefix: the files and the message differ
/// each time.
const COMMIT_PREFIXES: &[[&str; 2]] = &[["git", "add"], ["git", "commit"]];

/// Whether the command asks every time, whatever was allowed: one that would
/// be dangerous inside the sandbox too, or that deletes, takes administrator
/// rights or does anything else its prompt names as a danger.
fn always_asks(args: &serde_json::Value) -> bool {
    is_dangerous_in_itself(args)
        || args
            .get("command")
            .and_then(|v| v.as_str())
            .is_none_or(|command| koda_command::reading::read(command, None).is_risky())
}

/// A command line of plain commands, and where they run.
struct Placed {
    /// The repository they work in, if they do.
    repository: Option<std::path::PathBuf>,
    commands: Vec<Vec<String>>,
}

impl Placed {
    /// What a yes for the thread belongs to: the repository, or nothing
    /// for the project's folder.
    fn scope(&self) -> String {
        self.repository
            .as_ref()
            .map(|at| at.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// [`plain_commands`], after an optional `cd` to a repository's folder, which
/// the yes then belongs to: with Koda opened on a folder of repositories,
/// each has its own. `None` too for a `cd` to a folder outside any.
fn placed_commands(command: &str, project_root: &Path) -> Option<Placed> {
    // A carriage return and the like are part of a word to the shell, and
    // blank to the eye and to what trims.
    if command
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return None;
    }
    // `a &>/dev/null b` is `a &` and then `b` to some shells.
    if koda_command::bash_safety::strip_quoted_strings(command).contains("&>") {
        return None;
    }
    // `2>&1` and `2>/dev/null` write nothing.
    let command = koda_command::bash_safety::strip_redirections(command);
    let (folder, rest) = match leading_cd(&command, project_root) {
        Some((folder, rest)) => (folder, rest),
        None => (project_root.to_path_buf(), command.as_str()),
    };
    // What only shortens the output of the one before it needn't be named.
    let commands: Vec<Vec<String>> = plain_commands(rest, &folder)?
        .into_iter()
        .filter(|c| !(c.piped && koda_command::reading::is_filter(&c.words)))
        .map(|c| c.words)
        .collect();
    let repository = crate::saved_commands::repository_of(&folder);
    let in_project = resolve_through_links(&folder) == resolve_through_links(project_root);
    // Outside a repository git goes by one a command could make there.
    let git = commands.iter().any(|argv| argv[0] == "git");
    // `gh` runs git for itself.
    let gh = commands.iter().any(|argv| argv[0] == "gh");
    if (git || gh && repository.is_some())
        && (crate::saved_commands::git_goes_further(&folder) || adds_and_looks(&commands))
    {
        return None;
    }
    (repository.is_some() || in_project && !git).then_some(Placed {
        repository,
        commands,
    })
}

/// Whether a line stages files and then may have git look into what it staged:
/// with another repository among them, whose settings can name programs, that
/// runs them. What is known not to look is one commit with its message, a push
/// and `git log`; another program's own work with git, but for `gh`'s, is that
/// program's, which a yes to it covers.
fn adds_and_looks(commands: &[Vec<String>]) -> bool {
    let (mut added, mut committed) = (false, false);
    commands.iter().any(|argv| {
        let words: Vec<&str> = argv.iter().map(String::as_str).collect();
        let looks = match words.as_slice() {
            ["gh", ..] => true,
            ["git", "push" | "log", ..] => false,
            ["git", "commit", options @ ..] => {
                std::mem::replace(&mut committed, true) || !only_gives_a_message(options)
            }
            ["git", ..] => true,
            _ => false,
        };
        let found = added && looks;
        added |= words.starts_with(&["git", "add"]);
        found
    })
}

/// Whether a commit's `options` are its message and nothing that has git look
/// at the files again, as an editor's text or a dry run does.
fn only_gives_a_message(options: &[&str]) -> bool {
    let mut message = false;
    let mut words = options.iter();
    while let Some(word) = words.next() {
        match *word {
            "-m" | "-qm" | "-sm" | "-nm" | "--message" => {
                message = true;
                words.next();
            }
            "--trailer" => {
                words.next();
            }
            "-q" | "-s" | "-n" | "--quiet" | "--signoff" | "--no-verify" | "--no-gpg-sign" => {}
            word if word.starts_with("--message=") => message = true,
            word if word.starts_with("--trailer=") => {}
            _ => return false,
        }
    }
    message
}

/// The folder a command line first changes to, and what comes after:
/// `cd ~/a && git push`. `None` when it starts otherwise, or the folder isn't
/// there. Not with a `..` either: after a link the shell goes back to where
/// the link is, and the file system to where it leads.
fn leading_cd<'a>(command: &'a str, project_root: &Path) -> Option<(std::path::PathBuf, &'a str)> {
    let (at, sep) = ["&&", ";", "\n"]
        .iter()
        .filter_map(|sep| Some((command.find(sep)?, sep.len())))
        .min()?;
    // Only what the shell takes for blank: a folder's name can end in a
    // no-break space.
    let blank = [' ', '\t'];
    let head = command.get(..at)?.trim_matches(blank);
    let named = head.strip_prefix("cd ")?.trim_matches(blank);
    if named
        .chars()
        .any(|c| c.is_whitespace() && !blank.contains(&c))
    {
        return None;
    }
    let (named, home) = match named.strip_prefix("~/") {
        Some(rest) => (rest, Some(std::env::var_os("HOME")?)),
        None => (named, None),
    };
    if named.contains(|c: char| "<>`$(){}\\#*?[]~^|&!".contains(c)) {
        return None;
    }
    let words = shlex::split(named)?;
    let [folder] = &words[..] else {
        return None;
    };
    if folder.starts_with('-') || folder.split('/').any(|part| part == "..") {
        return None;
    }
    let base: std::path::PathBuf = home.map_or_else(|| project_root.to_path_buf(), Into::into);
    // Not through a link: a command running beside this one could lead it
    // somewhere else before the shell gets there. The system's own is fine.
    let base = base.canonicalize().ok()?;
    let folder = base.join(folder);
    let real = folder.canonicalize().ok()?;
    let straight = folder.components().collect::<std::path::PathBuf>();
    if real != straight && real.strip_prefix("/private").ok() != straight.strip_prefix("/").ok() {
        return None;
    }
    folder
        .is_dir()
        .then_some((folder, command.get(at + sep..)?))
}

/// What a lasting yes to a command leaving the sandbox would cover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// The commands, each by its start or word for word.
    pub commands: Vec<ThreadCommand>,
    /// The repository it can be kept for, when it can: the one the commands
    /// work in.
    pub repository: Option<std::path::PathBuf>,
    /// What the thread's yes belongs to ([`Placed::scope`]).
    scope: String,
}

/// The start of `argv` that a yes covers when the model named no
/// `prefix_rule`: Claude Code works it out for itself too. Only for the few
/// `git` commands whose other words differ each time; `git push` stands as it
/// is, and so does any other program, whose words Koda doesn't know.
fn own_prefix(argv: &[String]) -> Option<Vec<String>> {
    let words: Vec<&str> = argv.iter().take(2).map(String::as_str).collect();
    matches!(words[..], ["git", "add" | "commit" | "fetch" | "pull"]).then(|| argv[..2].to_vec())
}

/// What a yes that lasts covers for a command leaving the sandbox; `None`
/// when it has to ask every time.
///
/// The model may name a prefix in `prefix_rule`, which has to fit a command
/// in it and not be one of `BANNED_PREFIXES`; without one, Koda uses its own
/// (`own_prefix`). A command that always asks isn't offered, nor an entry
/// the prompt has no room for. In a joined command every command gets an
/// entry of its own, as in Claude Code, so that one yes is enough: the prefix
/// where it fits, `git add` and `git commit` by theirs, and any other word
/// for word, since nobody named a prefix for it.
pub fn offer(args: &serde_json::Value, project_root: &Path) -> Option<Offer> {
    let placed = placed_commands(args.get("command")?.as_str()?, project_root)?;
    let rule: Option<Vec<String>> = match args.get("prefix_rule").filter(|rule| !rule.is_null()) {
        Some(rule) => Some(
            rule.as_array()?
                .iter()
                .map(|word| word.as_str().map(str::to_string))
                .collect::<Option<_>>()?,
        ),
        None => None,
    };
    let repository = placed.repository.as_deref();
    // Git's work with a remote counts only with the repository's own ones and
    // options that are known; anything else in it asks each time.
    let odd = |argv: &Vec<String>| {
        argv[0] == "git"
            && argv.get(1).is_some_and(|sub| {
                ["add", "commit", "fetch", "pull", "push"].contains(&sub.as_str())
            })
            && !crate::saved_commands::start_covers(&argv[..2], argv, repository)
    };
    if always_asks(args)
        || placed.commands.iter().any(odd)
        || rule.as_ref().is_some_and(|rule| {
            is_banned(rule) || !placed.commands.iter().any(|argv| argv.starts_with(rule))
        })
    {
        return None;
    }
    let scope = placed.scope();
    // One that names another place itself doesn't belong to this one.
    let kept_for = placed
        .repository
        .clone()
        .filter(|at| at.to_str().is_some())
        .filter(|_| {
            !placed
                .commands
                .iter()
                .any(|argv| koda_command::reading::lasting::names_another_place(argv))
        });
    let mut covered = Vec::new();
    for argv in placed.commands {
        let named = rule
            .as_ref()
            .filter(|rule| crate::saved_commands::start_covers(rule, &argv, repository));
        let entry = if let Some(rule) = named {
            ThreadCommand::Prefix(rule.clone())
        } else if let Some(prefix) = own_prefix(&argv).filter(|_| {
            rule.is_none()
                || COMMIT_PREFIXES
                    .iter()
                    .any(|prefix| argv.iter().take(2).eq(prefix))
        }) {
            ThreadCommand::Prefix(prefix)
        } else if argv.iter().enumerate().any(|(at, word)| {
            // `git rm a` and `go vet ./cmd` name no program there.
            let argument = at > 0 && ["rm", "./cmd", "cmd", "env"].contains(&word.as_str());
            word != "git" && !argument && is_banned(std::slice::from_ref(word))
        }) {
            // `… | timeout 30 python3` runs whatever comes before it.
            return None;
        } else {
            ThreadCommand::Exact(argv)
        };
        // Other than ASCII can be wider than it counts, or not show at all.
        let (ThreadCommand::Prefix(words) | ThreadCommand::Exact(words)) = &entry;
        let plain = |c: char| c == ' ' || c.is_ascii_graphic();
        if !words.iter().all(|word| word.chars().all(plain))
            || entry.shown().chars().count() > MAX_SHOWN
        {
            return None;
        }
        if !covered.contains(&entry) {
            covered.push(entry);
        }
    }
    (covered.len() <= MAX_THREAD_COMMANDS).then_some(Offer {
        commands: covered,
        repository: kept_for,
        scope,
    })
}

/// The keys a call can be allowed for the thread under, or `None` when it
/// has to ask every time. Only a joined command has more than one.
///
/// Only a [`ToolEffect::LocalMutation`] inside the project or the notes
/// vault qualifies. Destructive calls (including leaving the sandbox),
/// remote actions and anything else that trips the outside-project floor
/// keep asking.
///
/// The key is what the user saw and said yes to, as in Codex:
/// - **Bash:** the exact command (and whether it runs in the background).
/// - **Edit, Write:** the file, so later edits to it don't ask; in the
///   notes vault, the vault ([`notes_vault_key`]), as Codex's `grant_root`
///   allows writes under a root for the rest of the thread.
/// - **Anything else:** the exact arguments.
pub fn thread_allow_keys(
    tool_name: &str,
    args: &serde_json::Value,
    effect: ToolEffect,
    project_root: &Path,
    notes_vault: Option<&Path>,
) -> Option<Vec<String>> {
    // A fetch from a site: "allow for thread" covers the site, as Claude
    // Code's allow covers a domain.
    if tool_name == "WebFetch" && effect == ToolEffect::RemoteAction {
        let url = args.get("url").and_then(|v| v.as_str())?;
        let host = crate::tools::web_fetch::host_of(url)?;
        return Some(vec![format!("WebFetch\0{host}")]);
    }
    // A command asking to leave the sandbox: see [`ThreadAllows::covers`].
    if tool_name == "Bash" && crate::tools::shell::wants_outside_sandbox(args) {
        return offer(args, project_root).map(|offer| {
            let key = |command: &ThreadCommand| command.key(&offer.scope);
            offer.commands.iter().map(key).collect()
        });
    }
    // A yes to one job is for that one alone, and so is one to a message.
    if effect != ToolEffect::LocalMutation
        || tool_name == crate::tools::jobs::NAME
        || crate::tools::thread_messages::sends(tool_name)
    {
        return None;
    }
    match edit_target(tool_name, args, project_root, notes_vault) {
        EditTarget::Free => {}
        EditTarget::AsksEveryTime => return None,
        EditTarget::NotesVault(vault) => return Some(vec![notes_vault_key(&vault)]),
    }
    let subject = match tool_name {
        "Bash" => {
            let command = args.get("command").and_then(|v| v.as_str())?.trim();
            let background = args["background"].as_bool().unwrap_or(false);
            format!("{background}\0{command}")
        }
        "Edit" | "Write" => file_tool_target(tool_name, args, project_root)?
            .to_string_lossy()
            .into_owned(),
        _ => args.to_string(),
    };
    Some(vec![format!("{tool_name}\0{subject}")])
}

// ── Tests ─────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(args: &serde_json::Value, root: &Path) -> Option<Vec<ThreadCommand>> {
        offer(args, root).map(|offer| offer.commands)
    }

    /// A background agent's call runs in the stricter of its own trust and
    /// its thread's mode now: a switch to Plan reaches it, a switch back
    /// gives it back its own and no more, and without a thread it keeps
    /// its own.
    #[test]
    fn a_followed_mode_is_the_stricter_of_its_own_and_the_thread_s() {
        use TrustMode::{Auto, Plan};
        for (own, thread, expected) in [
            (Auto, Some(Auto), Auto),
            (Auto, Some(Plan), Plan),
            (Plan, Some(Auto), Plan),
            (Plan, Some(Plan), Plan),
            (Auto, None, Auto),
            (Plan, None, Plan),
        ] {
            let shared = thread.map(new_shared_trust);
            let followed = FollowedMode::new(own, shared.clone());
            assert_eq!(followed.now(), expected, "own {own:?}, thread {thread:?}");
            // Read at each call: the thread's later switch is seen.
            if let Some(shared) = &shared {
                set_trust(shared, Plan);
                assert_eq!(followed.now(), Plan, "own {own:?}, switched to Plan");
                set_trust(shared, Auto);
                assert_eq!(followed.now(), own, "own {own:?}, switched back to Auto");
            }
        }
    }

    // ── Mode tests ──

    #[test]
    fn modes_cycle_order_and_clamp() {
        assert_eq!(TrustMode::Auto.next(), TrustMode::Plan);
        assert_eq!(TrustMode::Plan.next(), TrustMode::Auto);
        assert!(TrustMode::Plan < TrustMode::Auto);
        for (parent, child, want) in [
            (TrustMode::Plan, TrustMode::Auto, TrustMode::Plan),
            (TrustMode::Auto, TrustMode::Plan, TrustMode::Plan),
            (TrustMode::Auto, TrustMode::Auto, TrustMode::Auto),
        ] {
            assert_eq!(
                TrustMode::clamp(parent, child),
                want,
                "{parent:?} {child:?}"
            );
        }
    }

    // ── #1022 B19: derive_child_trust contract ──
    //
    // The helper *is* `clamp` underneath, so the matrix duplicates
    // the `test_clamp` cases. That duplication is intentional:
    //
    // - `test_clamp` pins the math.
    // - These tests pin the **named contract** — if a future refactor
    //   inlines `clamp` back into call sites, these tests still pass
    //   (clamp didn't break) but the structural lint test in
    //   `koda-cli/tests/suite/regression_test.rs` catches the call-site
    //   regression. Tests target different layers; both must hold.
    //
    // The naming (`fork_identity`, `named_clamps_down`,
    // `child_already_stricter_passes_through`) documents the
    // architectural cases each call site exercises.

    #[test]
    fn derive_child_trust_fork_identity() {
        // Fork passes (mode, mode) — helper collapses to identity.
        // Documents that the symmetry is preserved.
        for parent in [TrustMode::Plan, TrustMode::Auto] {
            assert_eq!(
                derive_child_trust(parent, parent),
                parent,
                "fork (parent==declared) must return parent verbatim"
            );
        }
    }

    #[test]
    fn derive_child_trust_named_clamps_down() {
        // A named child declaring Auto under a Plan parent is narrowed to
        // Plan; one declaring Plan under Auto stays Plan. Clamp never
        // widens.
        assert_eq!(
            derive_child_trust(TrustMode::Plan, TrustMode::Auto),
            TrustMode::Plan
        );
        assert_eq!(
            derive_child_trust(TrustMode::Auto, TrustMode::Plan),
            TrustMode::Plan
        );
    }

    #[test]
    fn derive_child_trust_is_commutative_in_min_but_not_in_meaning() {
        // Math is symmetric: min(a, b) == min(b, a).
        // But the *contract* is asymmetric: arg 1 is parent runtime,
        // arg 2 is declared. This test pins that the math is
        // commutative (so no path is order-sensitive in result),
        // while the function name and docstring make the semantic
        // asymmetry explicit. Catches a refactor that introduces
        // *non-commutative* behavior (e.g. "if declared is Plan
        // unconditionally allow it") which would silently change
        // dispatch semantics.
        for a in [TrustMode::Plan, TrustMode::Auto] {
            for b in [TrustMode::Plan, TrustMode::Auto] {
                assert_eq!(derive_child_trust(a, b), derive_child_trust(b, a));
            }
        }
    }

    #[test]
    fn modes_parse_show_and_default_to_auto() {
        assert_eq!(TrustMode::parse("auto"), Some(TrustMode::Auto));
        assert_eq!(TrustMode::parse("Plan"), Some(TrustMode::Plan));
        // Safe is gone, and so are the old aliases.
        for gone in ["safe", "yolo", "confirm", "readonly", "nope"] {
            assert_eq!(TrustMode::parse(gone), None, "{gone}");
        }
        assert_eq!(TrustMode::from(0), TrustMode::Plan);
        assert_eq!(TrustMode::from(1), TrustMode::Auto);
        assert_eq!(TrustMode::from(99), TrustMode::Plan, "fail-safe to Plan");
        assert_eq!(TrustMode::Plan.to_string(), "plan");
        assert_eq!(TrustMode::Auto.to_string(), "auto");
        assert_eq!(TrustMode::default(), TrustMode::Auto);
        let shared = new_shared_trust(TrustMode::Auto);
        assert_eq!(cycle_trust(&shared), TrustMode::Plan);
        assert_eq!(read_trust(&shared), TrustMode::Plan);
    }

    // ── Tool approval tests ──

    const READ_ONLY_TOOLS: &[&str] = &[
        "Read",
        "List",
        "Grep",
        "Glob",
        "ListAgents",
        "InvokeAgent",
        "WebSearch",
        "SearchThreads",
        "ReadThread",
        "ListSkills",
        "ActivateSkill",
        // TodoWrite mutates Koda-owned thread state only — no FS impact —
        // so it must auto-approve in every trust mode (#1212).
        "TodoWrite",
    ];

    #[test]
    fn test_read_tools_always_approved() {
        for tool in READ_ONLY_TOOLS {
            for mode in [TrustMode::Plan, TrustMode::Auto] {
                assert_eq!(
                    check_tool(tool, &serde_json::json!({}), mode, None),
                    ToolApproval::AutoApprove,
                    "{tool} should auto-approve in {mode:?}"
                );
            }
        }
    }

    #[test]
    fn test_plan_blocks_all_writes() {
        for tool in ["Write", "Edit"] {
            assert_eq!(
                check_tool(tool, &serde_json::json!({}), TrustMode::Plan, None),
                ToolApproval::Blocked,
                "{tool} should be blocked in Plan mode"
            );
        }
    }

    #[test]
    fn test_auto_approves_non_outside() {
        // On platforms with sandbox available, Auto mode auto-approves mutations.
        // If sandbox is unavailable, mutations downgrade to NeedsConfirmation (#860).
        let expected = if crate::sandbox::is_available() {
            ToolApproval::AutoApprove
        } else {
            ToolApproval::NeedsConfirmation
        };
        for tool in ["Write", "Edit"] {
            assert_eq!(
                check_tool(tool, &serde_json::json!({}), TrustMode::Auto, None),
                expected,
                "{tool} in Auto mode"
            );
        }
        // Read-only tools always auto-approve regardless of sandbox.
        assert_eq!(
            check_tool("WebSearch", &serde_json::json!({}), TrustMode::Auto, None),
            ToolApproval::AutoApprove,
        );
    }

    /// `WebFetch` asks, as Claude Code's does in its default and acceptEdits
    /// modes, except for a preapproved documentation site, in Plan and in
    /// Auto alike, and "allow for thread" covers the site.
    #[test]
    fn web_fetch_asks_except_for_documentation_sites() {
        let docs = serde_json::json!({"url": "https://doc.rust-lang.org/std/", "prompt": "q"});
        for url in [
            "https://example.com/a",
            "https://attacker.example/?d=c2VjcmV0",
            "https://doc.rust-lang.org.example.com/",
        ] {
            let site = serde_json::json!({"url": url, "prompt": "q"});
            for mode in [TrustMode::Plan, TrustMode::Auto] {
                assert_eq!(
                    check_tool("WebFetch", &site, mode, None),
                    ToolApproval::NeedsConfirmation,
                    "{url} in {mode:?}"
                );
            }
        }
        for mode in [TrustMode::Plan, TrustMode::Auto] {
            assert_eq!(
                check_tool("WebFetch", &docs, mode, None),
                ToolApproval::AutoApprove,
                "{mode:?}"
            );
        }
        let root = Path::new("/project");
        let key = |url: &str| {
            let args = serde_json::json!({"url": url, "prompt": "q"});
            thread_allow_keys(
                "WebFetch",
                &args,
                resolve_tool_effect("WebFetch", &args),
                root,
                None,
            )
        };
        assert_eq!(
            key("https://Example.com/a"),
            key("http://example.com/b?x=1")
        );
        assert_ne!(key("https://example.com/a"), key("https://example.org/a"));
        assert!(key("https://example.com/a").is_some());
    }

    #[test]
    fn test_auto_destructive_needs_confirmation() {
        // #1250: In Auto mode, destructive ops require human confirmation
        // even though normal mutating ops auto-approve. Rationale: the user
        // said YOLO for normal work, not for `rm -rf /`.
        //
        // Pre-#1250 this returned AutoApprove (when sandbox available); the
        // tightening here matches the principle that destructive operations
        // (`rm -rf`, `git reset --hard`, `git push --force`, ...) deserve a
        // second look regardless of trust mode.
        assert_eq!(
            check_tool(
                "Bash",
                &serde_json::json!({"command": "rm -rf build"}),
                TrustMode::Auto,
                None
            ),
            ToolApproval::NeedsConfirmation,
        );
    }

    #[test]
    fn test_auto_local_mutation_auto_approved_with_sandbox() {
        // Non-destructive mutations still auto-approve in Auto when sandbox
        // is available. Without sandbox, downgrade to NeedsConfirmation (#860).
        let expected = if crate::sandbox::is_available() {
            ToolApproval::AutoApprove
        } else {
            ToolApproval::NeedsConfirmation
        };
        assert_eq!(
            check_tool(
                "Write",
                &serde_json::json!({"path": "foo.rs", "content": "x"}),
                TrustMode::Auto,
                None
            ),
            expected,
        );
    }

    /// Leaving the sandbox needs the user's yes whatever the command does:
    /// asked in Auto, refused in Plan and in sub-agents, where no
    /// one can answer.
    #[test]
    fn test_bash_outside_sandbox_always_needs_the_user() {
        let args = serde_json::json!({
            "command": "git ls-remote origin",
            "outside_sandbox": true,
            "reason": "List the remote's branches over SSH",
        });
        assert_eq!(
            check_tool("Bash", &args, TrustMode::Auto, None),
            ToolApproval::NeedsConfirmation
        );
        assert_eq!(
            check_tool("Bash", &args, TrustMode::Plan, None),
            ToolApproval::Blocked
        );
        // The same command in the sandbox is read-only and runs freely.
        let sandboxed = serde_json::json!({"command": "git ls-remote origin"});
        assert_eq!(
            check_tool("Bash", &sandboxed, TrustMode::Auto, None),
            ToolApproval::AutoApprove
        );
    }

    /// gh destructive commands need confirmation in Auto (#518).
    #[test]
    fn test_gh_destructive_needs_confirmation_in_auto() {
        for cmd in [
            "gh pr merge 42 --squash",
            "gh issue delete 42",
            "gh repo delete owner/repo",
        ] {
            let args = serde_json::json!({"command": cmd});
            assert_eq!(
                check_tool("Bash", &args, TrustMode::Auto, None),
                ToolApproval::NeedsConfirmation,
                "{cmd} should need confirmation in Auto mode"
            );
        }
    }

    /// gh mutation commands auto-approve in Auto (#518).
    #[test]
    fn test_gh_mutation_auto_approved_in_auto() {
        for cmd in [
            "gh issue create --title 'bug'",
            "gh issue edit 42",
            "gh pr create",
        ] {
            let args = serde_json::json!({"command": cmd});
            assert_eq!(
                check_tool("Bash", &args, TrustMode::Auto, None),
                ToolApproval::AutoApprove,
                "{cmd} should auto-approve in Auto mode"
            );
        }
    }

    #[test]
    fn test_dangerous_bash_needs_confirmation_in_auto() {
        let args = serde_json::json!({"command": "rm -rf target/"});
        assert_eq!(
            check_tool("Bash", &args, TrustMode::Auto, None),
            ToolApproval::NeedsConfirmation,
        );
    }

    #[test]
    fn plan_runs_bash_in_its_read_only_sandbox_and_refuses_the_dangerous() {
        // Plan's sandbox keeps the project read-only, so a command runs
        // there without asking, as in Codex's read-only mode; with no
        // sandbox to hold it, or when it's destructive, it's refused.
        let args = serde_json::json!({"command": "cargo test"});
        let expected = if crate::sandbox::is_available() {
            ToolApproval::AutoApprove
        } else {
            ToolApproval::Blocked
        };
        assert_eq!(check_tool("Bash", &args, TrustMode::Plan, None), expected);
        for args in [
            serde_json::json!({"command": "rm -rf target"}),
            serde_json::json!({"command": "ls", "outside_sandbox": true, "reason": "x"}),
        ] {
            assert_eq!(
                check_tool("Bash", &args, TrustMode::Plan, None),
                ToolApproval::Blocked,
                "{args}"
            );
        }
    }

    #[test]
    fn test_invoke_agent_auto_approved() {
        let args = serde_json::json!({"agent_name": "reviewer", "prompt": "review this"});
        for mode in [TrustMode::Plan, TrustMode::Auto] {
            assert_eq!(
                check_tool("InvokeAgent", &args, mode, None),
                ToolApproval::AutoApprove,
            );
        }
    }

    // ── Path scoping tests (#218) ──────────────────────────

    #[test]
    fn test_write_outside_project_needs_confirmation() {
        let root = Path::new("/home/user/project");
        let args = serde_json::json!({"path": "/etc/hosts"});
        assert_eq!(
            check_tool("Write", &args, TrustMode::Auto, Some(root)),
            ToolApproval::NeedsConfirmation,
        );
    }

    #[test]
    fn test_write_inside_project_auto_approved() {
        let root = Path::new("/home/user/project");
        let args = serde_json::json!({"path": "src/main.rs"});
        assert_eq!(
            check_tool("Write", &args, TrustMode::Auto, Some(root)),
            ToolApproval::AutoApprove,
        );
    }

    /// An MCP tool with no hints may reach anything: Auto asks, as Codex
    /// does, and Plan refuses it.
    #[test]
    fn an_mcp_tool_that_may_reach_anything_asks() {
        let root = Path::new("/home/user/project");
        let args = serde_json::json!({});
        assert_eq!(
            check_tool("tracker__close", &args, TrustMode::Auto, Some(root)),
            ToolApproval::NeedsConfirmation,
        );
        assert_eq!(
            check_tool("tracker__close", &args, TrustMode::Plan, Some(root)),
            ToolApproval::Blocked,
        );
        // A page off the documentation list is a remote action too, and
        // asks in Auto.
        let fetch = serde_json::json!({ "url": "https://example.com/" });
        assert_eq!(
            check_tool("WebFetch", &fetch, TrustMode::Auto, Some(root)),
            ToolApproval::NeedsConfirmation,
        );
    }

    /// What the kernel keeps read-only in the project asks for a file tool
    /// too: a hook or `core.fsmonitor` written by Edit would run outside the
    /// sandbox at the next `git commit`.
    #[test]
    fn an_edit_of_git_or_agent_files_asks() {
        let root = Path::new("/home/user/project");
        for path in [
            ".git/hooks/pre-commit",
            ".git/config",
            ".git",
            // A repository inside the project.
            "group/tool/.git/hooks/pre-commit",
            "tool/.git/config",
            "tool/.GIT/config",
            ".koda/agents/reviewer.json",
            ".koda/skills/x/SKILL.md",
        ] {
            for tool in ["Write", "Edit"] {
                let args = serde_json::json!({ "path": path });
                assert_eq!(
                    check_tool(tool, &args, TrustMode::Auto, Some(root)),
                    ToolApproval::NeedsConfirmation,
                    "{tool} {path}"
                );
                assert_eq!(
                    check_tool(tool, &args, TrustMode::Plan, Some(root)),
                    ToolApproval::Blocked,
                    "{tool} {path}"
                );
            }
        }
        // A name that only starts the same way is ordinary.
        let args = serde_json::json!({ "path": ".github/workflows/ci.yml" });
        assert_eq!(
            check_tool("Write", &args, TrustMode::Auto, Some(root)),
            ToolApproval::AutoApprove,
        );
    }

    /// Also where those folders are links, there or not yet.
    #[cfg(unix)]
    #[test]
    fn an_edit_in_a_linked_agent_or_skill_folder_asks() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        std::fs::create_dir(root.join(".koda")).unwrap();
        std::fs::create_dir_all(root.join("shared/agents")).unwrap();
        for kind in ["agents", "skills"] {
            let link = root.join(".koda").join(kind);
            std::os::unix::fs::symlink(Path::new("../shared").join(kind), link).unwrap();
        }
        for (path, expected) in [
            (".koda/agents/x.json", ToolApproval::NeedsConfirmation),
            ("shared/agents/x.json", ToolApproval::NeedsConfirmation),
            ("shared/skills/x/SKILL.md", ToolApproval::NeedsConfirmation),
            ("shared/notes.md", ToolApproval::AutoApprove),
        ] {
            for tool in ["Write", "Edit"] {
                let args = serde_json::json!({ "path": path });
                let approval = check_tool(tool, &args, TrustMode::Auto, Some(root));
                assert_eq!(approval, expected, "{tool} {path}");
            }
        }
        // The same for a notes vault that holds such links, which a yes for
        // the thread doesn't cover.
        let elsewhere = tempfile::tempdir().unwrap();
        for (path, every_time) in [("shared/agents/x.json", true), ("shared/notes.md", false)] {
            let args = serde_json::json!({ "path": root.join(path) });
            let target = edit_target("Write", &args, elsewhere.path(), Some(root));
            let asks = matches!(target, EditTarget::AsksEveryTime);
            assert_eq!(asks, every_time, "{path}");
        }
    }

    /// In a thread on the home folder an edit of a credential asks, as the
    /// sandbox keeps commands from changing it. A thread on the credential's
    /// own folder works there.
    #[test]
    fn an_edit_of_a_credential_in_the_project_asks() {
        let home = std::path::PathBuf::from(std::env::var("HOME").unwrap());
        let cases = [
            ("", ".ssh/authorized_keys", ToolApproval::NeedsConfirmation),
            ("", ".config/gh/hosts.yml", ToolApproval::NeedsConfirmation),
            ("", ".netrc", ToolApproval::NeedsConfirmation),
            ("", ".gitconfig", ToolApproval::NeedsConfirmation),
            ("", ".sshrc", ToolApproval::AutoApprove),
            ("", "notes.txt", ToolApproval::AutoApprove),
            (".ssh", "config", ToolApproval::AutoApprove),
        ];
        for (project, path, expected) in cases {
            let args = serde_json::json!({ "path": path });
            let approval = check_tool("Write", &args, TrustMode::Auto, Some(&home.join(project)));
            assert_eq!(approval, expected, "~/{project}: {path}");
        }
    }

    #[test]
    fn test_edit_with_dotdot_escape_needs_confirmation() {
        let root = Path::new("/home/user/project");
        let args = serde_json::json!({"path": "../../../etc/passwd"});
        assert_eq!(
            check_tool("Edit", &args, TrustMode::Auto, Some(root)),
            ToolApproval::NeedsConfirmation,
        );
    }

    #[test]
    fn a_commands_paths_dont_decide_its_approval() {
        // As in Codex: the sandbox holds a command wherever it reads, and
        // a forced `rm` asks wherever it points. With no sandbox every
        // command asks anyway.
        let root = Path::new("/home/user/project");
        let contained = if crate::sandbox::is_available() {
            ToolApproval::AutoApprove
        } else {
            ToolApproval::NeedsConfirmation
        };
        for command in ["cd /etc && ls", "cat ../other/notes.md", "cd ~ && ls"] {
            let args = serde_json::json!({ "command": command });
            assert_eq!(
                check_tool("Bash", &args, TrustMode::Auto, Some(root)),
                contained,
                "{command}"
            );
        }
        let args = serde_json::json!({"command": "cd /tmp && rm -rf x"});
        assert_eq!(
            check_tool("Bash", &args, TrustMode::Auto, Some(root)),
            ToolApproval::NeedsConfirmation,
        );
    }

    #[test]
    fn test_bash_cd_inside_auto_approved() {
        let root = Path::new("/home/user/project");
        let args = serde_json::json!({"command": "cd src && ls"});
        assert_eq!(
            check_tool("Bash", &args, TrustMode::Auto, Some(root)),
            ToolApproval::AutoApprove,
        );
    }

    #[test]
    fn test_no_project_root_skips_path_check() {
        let args = serde_json::json!({"path": "/etc/hosts"});
        assert_eq!(
            check_tool("Write", &args, TrustMode::Auto, None),
            ToolApproval::AutoApprove,
        );
    }

    // ── Temp path allowlist (#560) ──

    #[test]
    fn test_write_to_tmp_auto_approved() {
        let root = Path::new("/home/user/project");
        let args = serde_json::json!({"path": "/tmp/issue-draft.md"});
        assert_eq!(
            check_tool("Write", &args, TrustMode::Auto, Some(root)),
            ToolApproval::AutoApprove,
            "/tmp writes should auto-approve"
        );
    }

    #[test]
    fn test_bash_cd_tmp_auto_approved() {
        let root = Path::new("/home/user/project");
        let args = serde_json::json!({"command": "cd /tmp && ls"});
        assert_eq!(
            check_tool("Bash", &args, TrustMode::Auto, Some(root)),
            ToolApproval::AutoApprove,
            "cd /tmp should auto-approve"
        );
    }

    /// #1232 §8b: writing to `/var/folders/.../T/...` (macOS scratch
    /// root) must auto-approve in Auto mode even without `$TMPDIR`
    /// in the env. The pre-PR repro was a sub-process inheriting a
    /// stripped env, losing `$TMPDIR`, and prompting on every
    /// scratchpad write — the env-independent `/var/folders/`
    /// prefix in `is_safe_external_path` is the safety belt.
    #[test]
    fn test_write_to_var_folders_auto_approved() {
        let root = Path::new("/home/user/project");
        let args = serde_json::json!({"path": "/var/folders/xx/yy/T/scratch.md"});
        assert_eq!(
            check_tool("Write", &args, TrustMode::Auto, Some(root)),
            ToolApproval::AutoApprove,
            "/var/folders/* writes should auto-approve in Auto (#1232 §8b) \
             — it's macOS's scratch root, env-independent"
        );
    }

    /// #1232 §8b: writing to `~/.cache/koda/` (koda's own cache
    /// zone) must auto-approve in Auto mode. Without this the model
    /// would get a confirm prompt every time it touched its own
    /// cache, which is absurd.
    #[test]
    fn test_write_to_koda_cache_auto_approved() {
        let root = Path::new("/home/user/project");
        // Use the real $HOME so the test mirrors production resolution.
        let home = std::env::var("HOME").expect("HOME must be set in test env");
        let path = format!("{home}/.cache/koda/test-scratch.json");
        let args = serde_json::json!({ "path": path });
        assert_eq!(
            check_tool("Write", &args, TrustMode::Auto, Some(root)),
            ToolApproval::AutoApprove,
            "~/.cache/koda/ writes should auto-approve in Auto (#1232 §8b)"
        );
    }

    #[test]
    fn test_write_to_etc_still_blocked() {
        let root = Path::new("/home/user/project");
        let args = serde_json::json!({"path": "/etc/hosts"});
        assert_eq!(
            check_tool("Write", &args, TrustMode::Auto, Some(root)),
            ToolApproval::NeedsConfirmation,
            "/etc writes should still need confirmation"
        );
    }

    #[test]
    fn coerce_top_level_does_not_affect_derive_child_trust() {
        // Sanity: the sub-agent dispatch path (`derive_child_trust`)
        // is the LEGITIMATE source of Plan and must remain untouched
        // by the top-level coercion. If a parent in Plan spawns a
        // child, the child stays in Plan — coercion never enters
        // the picture. This test pins that separation so a future
        // "unify all trust-routing" refactor can't accidentally
        // funnel sub-agents through a top-level coercion.
        let child_inherits = derive_child_trust(TrustMode::Plan, TrustMode::Auto);
        assert_eq!(
            child_inherits,
            TrustMode::Plan,
            "sub-agent must keep Plan; coercion is top-level-only"
        );
    }

    // ── Allow for this thread ──

    /// A folder with a repository in it that has the remote `origin`.
    fn repository() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        make_repository(&root);
        (dir, root)
    }

    fn make_repository(at: &Path) {
        std::fs::create_dir_all(at.join(".git")).unwrap();
        std::fs::write(at.join(".git/config"), "[remote \"origin\"]\n\turl = x\n").unwrap();
    }

    /// A command asking to leave the sandbox may be allowed for the thread
    /// by its `prefix_rule`, as Codex's model proposes one: only a plain
    /// command that starts with the prefix, and never one too broad to mean
    /// anything.
    #[test]
    fn an_escalations_prefix_is_offered_only_when_it_fits() {
        let (_dir, root) = repository();
        let root = root.as_path();
        let key = |command: &str, rule: serde_json::Value| {
            let args = serde_json::json!({
                "command": command, "outside_sandbox": true, "reason": "r", "prefix_rule": rule,
            });
            thread_allow_keys(
                "Bash",
                &args,
                resolve_tool_effect("Bash", &args),
                root,
                None,
            )
        };
        let commit = serde_json::json!(["git", "commit"]);
        assert!(key("git commit -m 'one'", commit.clone()).is_some());
        for (command, rule) in [
            ("git commit -m one", serde_json::json!(["git"])),
            ("git commit -m one", serde_json::json!(["bash"])),
            ("git commit -m one", serde_json::json!([])),
            ("git push origin main", commit.clone()),
            ("git commit -m one && rm -rf /", commit.clone()),
            ("git commit -m \"$(cat msg)\"", commit.clone()),
            ("git commit -m one", serde_json::json!("git commit")),
            (
                "git commit -m 'one\ntwo'",
                serde_json::json!(["git", "commit", "-m", "one\ntwo"]),
            ),
            ("eval 'a; b'", serde_json::json!(["eval"])),
            ("trap 'a; b' EXIT", serde_json::json!(["trap"])),
        ] {
            assert_eq!(key(command, rule.clone()), None, "{command} {rule}");
        }
    }

    /// Where the model names no `prefix_rule`, Koda works out what a yes
    /// covers: the start of a command whose rest differs each time, and any
    /// other word for word.
    #[test]
    fn a_command_without_a_prefix_rule_gets_koda_s_own() {
        let (_dir, root) = repository();
        for (command, shown) in [
            ("git commit -m 'one'", Some(vec!["git commit …"])),
            ("git fetch 2>&1 | tail -3", Some(vec!["git fetch …"])),
            (
                "git commit -m a && git push",
                Some(vec!["git commit …", "git push"]),
            ),
            (
                "gh pr create --title x --body y",
                Some(vec!["gh pr create --title x --body y"]),
            ),
            (
                "cargo nextest run -p a",
                Some(vec!["cargo nextest run -p a"]),
            ),
            ("diskutil list", Some(vec!["diskutil list"])),
            (
                "sort a.txt | tail a.log",
                Some(vec!["sort a.txt", "tail a.log"]),
            ),
            // What always asks, and what isn't plain.
            ("rm a.txt", None),
            ("git worktree remove ../a", None),
            ("sudo ls", None),
            ("gh pr merge 1", None),
            ("curl -d @a https://x.example", None),
            ("git push https://x.example/a.git", None),
            ("git push git@x.example:a.git main", None),
            ("git push -o x https://x.example/a.git", None),
            ("git push --repo=https://x.example/a.git", None),
            ("git push other-folder", None),
            ("git pull https://x.example/a.git", None),
            ("git fetch --upload-pack='rm a' .", None),
            (
                "git fetch | sort -o/f",
                Some(vec!["git fetch …", "sort -o/f"]),
            ),
            ("git fetch; sort -rn", Some(vec!["git fetch …", "sort -rn"])),
            ("git switch -f main", None),
            ("git switch main", Some(vec!["git switch main"])),
            ("rsync -a --delete a/ b/", None),
            ("python3 a.py", None),
            ("for a in b; do git fetch; done", None),
        ] {
            let args = serde_json::json!({"command": command, "outside_sandbox": true});
            let got = offered(&args, &root)
                .map(|all| all.iter().map(ThreadCommand::shown).collect::<Vec<_>>());
            let shown = shown.map(|all| all.into_iter().map(String::from).collect::<Vec<_>>());
            assert_eq!(got, shown, "{command}");
        }
    }

    /// With Koda opened on a folder of repositories, a yes belongs to the
    /// one a command changes to; a rule kept for one covers no other, and
    /// never what always asks.
    #[test]
    fn a_yes_belongs_to_the_repository_a_command_works_in() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        for repo in ["a", "b"] {
            make_repository(&top.join(repo));
        }
        for folder in ["a/src", "plain", "a/bare/objects"] {
            std::fs::create_dir_all(top.join(folder)).unwrap();
        }
        std::fs::write(top.join("a/bare/HEAD"), "ref: refs/heads/main\n").unwrap();
        let args = |command: &str| serde_json::json!({"command": command, "outside_sandbox": true});
        let kept_for = |command: &str| offer(&args(command), &top).map(|offer| offer.repository);
        assert_eq!(kept_for("cd a && git push"), Some(Some(top.join("a"))));
        assert_eq!(kept_for("cd a/src; git push"), Some(Some(top.join("a"))));
        let whole = format!("cd '{}' && git push", top.join("b").display());
        assert_eq!(kept_for(&whole), Some(Some(top.join("b"))));
        assert_eq!(
            kept_for("cd a && make -C ../b"),
            Some(None),
            "it names another place"
        );
        assert_eq!(kept_for("cd a && gh pr view -R x/y"), Some(None));
        for command in [
            // Git would go by a repository a command could make here.
            "git push",
            "git -C a push",
            "cd a/bare && git fetch",
            "cd a/src/.. && git push",
            "cd plain && make",
            "cd missing && git push",
            // The shell goes to a folder whose name ends in it.
            "cd a\u{a0} && git push",
            "cd a\r\ngit push",
            "cd a\u{b} && git push",
            "cd a && cd ../b && git push",
            "cd $X && git push",
            "cd - && git push",
        ] {
            assert_eq!(kept_for(command), None, "{command}");
        }

        crate::saved_commands::remember(std::collections::BTreeMap::from([(
            top.join("a").to_str().unwrap().to_string(),
            [
                "git push *",
                "git pull *",
                "git fetch *",
                "git rebase *",
                "git worktree *",
                "gh pr comment *",
                "cargo build *",
            ]
            .map(String::from)
            .to_vec(),
        )]));
        let thread = ThreadAllows::default();
        let covers = |command: &str| {
            let args = args(command);
            let effect = resolve_tool_effect("Bash", &args);
            thread.covers("Bash", &args, effect, &top, None)
        };
        assert!(covers("cd a && git push -u origin x 2>&1 | tail -3"));
        for command in [
            "cd b && git push",
            "git push",
            "cd a && git push --force",
            "cd a && git commit -m x &>/dev/null python3 x.py",
            "cd a && gh pr comment 1 -dR x/y",
            "cd a && git push https://x.example/a.git",
            "cd a && git worktree remove ../b",
            "cd a && git push && git add x",
            "cd a && git push -o x https://x.example/a.git",
            "cd a && git push --receive-pack=./x origin",
            "cd a && git pull https://x.example/a.git",
            "cd a && git fetch --upload-pack=./x .",
            "cd a && git fetch | sort -o/f",
            "cd a && git fetch | sort --compress-program=./x",
            "cd a && git rebase -x ./x main",
            "cd a/bare && git fetch",
            "cd a/src/.. && git push",
            "cd a && gh pr comment 1 -R x/y",
            "cd a && gh pr comment https://github.com/x/y/pull/1",
            "cd a && cargo build --manifest-path ../b/Cargo.toml",
            "cd a && cargo build --config build.rustc-wrapper=./x",
        ] {
            assert!(!covers(command), "{command}");
        }
        assert!(covers(
            "cd a && gh pr comment 1 --body x; cargo build --release"
        ));
        // For the thread, the same holds.
        let asked = args("cd b && git commit -m one");
        let effect = resolve_tool_effect("Bash", &asked);
        thread.insert(thread_allow_keys("Bash", &asked, effect, &top, None).unwrap());
        assert!(covers("cd b && git commit --amend --no-edit"));
        assert!(!covers("cd a && git commit -m one"));
    }

    /// A request to leave the sandbox with parts that needn't is answered to
    /// the model once; what it asks for next goes to the person.
    #[test]
    fn a_mixed_request_is_sent_back_once() {
        let allows = ThreadAllows::default();
        let mixed = "df -h; ls a; ls b; diskutil list";
        let hint = allows.sent_back(mixed).expect("three parts only read");
        for part in ["- df -h", "- ls a", "- ls b", "- diskutil list"] {
            assert!(hint.contains(part), "{hint}");
        }
        assert!(!hint.contains("repeat what"), "{hint}");
        assert_eq!(allows.sent_back(mixed), None, "asked about the second time");
        assert!(allows.sent_back(mixed).is_some(), "and then checked again");
        assert_eq!(allows.sent_back("diskutil list"), None);
        let hint = allows
            .sent_back("cd ~/a; ls a; ls b; ls c; git push")
            .unwrap();
        assert!(
            hint.contains("repeat what a part needs before it:\n- cd ~/a"),
            "{hint}"
        );
        allows.sent_back("diskutil list");
        // One that ran inside, and failed there, is a real need.
        allows.ran_inside("cat ~/.ssh/config");
        assert_eq!(allows.sent_back("cat ~/.ssh/config"), None);
        assert!(allows.sent_back("cat ~/.ssh/known_hosts").is_some());
    }

    /// Codex's banned prefixes Koda lacked until 2026-11-27 aren't offered
    /// either.
    #[test]
    fn codexs_whole_banned_list_is_refused() {
        for (command, rule) in [
            ("rm build.log", serde_json::json!(["rm"])),
            ("yarn run build", serde_json::json!(["yarn", "run"])),
            ("py -3 x.py", serde_json::json!(["py", "-3"])),
            ("pythonw x.py", serde_json::json!(["pythonw"])),
            ("pyw x.py", serde_json::json!(["pyw"])),
            ("pwsh -c ls", serde_json::json!(["pwsh", "-c"])),
            (
                "powershell -File x.ps1",
                serde_json::json!(["powershell", "-File"]),
            ),
            ("cmd /c dir", serde_json::json!(["cmd", "/c"])),
            ("Rscript x.R", serde_json::json!(["Rscript"])),
            (
                "/usr/bin/PYTHON3 x.py",
                serde_json::json!(["/usr/bin/PYTHON3"]),
            ),
        ] {
            let args = serde_json::json!({
                "command": command, "outside_sandbox": true, "reason": "r", "prefix_rule": rule,
            });
            assert_eq!(offered(&args, Path::new("/p")), None, "{command} {rule}");
        }
        let args = serde_json::json!({
            "command": "yarn run build", "outside_sandbox": true, "reason": "r",
            "prefix_rule": ["yarn", "run", "build"],
        });
        assert!(
            offered(&args, Path::new("/p")).is_some(),
            "a narrower prefix is fine"
        );
    }

    /// An allowed prefix covers later commands that start with it and ask
    /// to leave the sandbox, but not a compound command, another prefix, or
    /// one dangerous in itself.
    #[test]
    fn an_allowed_prefix_covers_what_starts_with_it_and_nothing_dangerous() {
        let (_dir, root) = repository();
        let root = root.as_path();
        let allows = ThreadAllows::default();
        let call = |command: &str| serde_json::json!({"command": command, "outside_sandbox": true});
        let covers = |command: &str| {
            let args = call(command);
            allows.covers(
                "Bash",
                &args,
                resolve_tool_effect("Bash", &args),
                root,
                None,
            )
        };
        assert!(!covers("git commit -m one"), "nothing allowed yet");
        for rule in [
            serde_json::json!(["git", "commit"]),
            serde_json::json!(["git", "push"]),
        ] {
            let mut args = call("git commit -m one");
            args["prefix_rule"] = rule.clone();
            if rule[1] == "push" {
                args["command"] = serde_json::json!("git push origin main");
            }
            let key = thread_allow_keys(
                "Bash",
                &args,
                resolve_tool_effect("Bash", &args),
                root,
                None,
            );
            allows.insert(key.expect("a valid prefix"));
        }
        assert!(covers("git commit -m two"));
        assert!(covers("git commit --amend --no-edit"));
        let trailer = crate::git::COMMIT_TRAILER;
        assert!(covers(&format!("git commit -m \"Fix it\n\n{trailer}\"")));
        assert!(covers("git commit -m 'Drop the rm -rf / step; it > all'"));
        assert!(covers("git push origin feature"));
        assert!(
            !covers("git push --force origin main"),
            "dangerous in itself"
        );
        // Not when the call names the allowed prefix as its own either.
        let mut forced = call("git push --force origin main");
        forced["prefix_rule"] = serde_json::json!(["git", "push"]);
        assert!(
            !allows.covers(
                "Bash",
                &forced,
                resolve_tool_effect("Bash", &forced),
                root,
                None
            ),
            "dangerous under its own prefix_rule"
        );
        assert!(!covers("git checkout main"), "another prefix");
        assert!(
            !covers("git commit -m one && git checkout main"),
            "another command joined to it"
        );
        let inside = serde_json::json!({"command": "git commit -m two"});
        assert!(
            !allows.covers(
                "Bash",
                &inside,
                resolve_tool_effect("Bash", &inside),
                root,
                None
            ),
            "a prefix is for commands that leave the sandbox"
        );
    }

    /// Shell syntax in quotes is text, so a commit message may hold it, as
    /// Koda's own co-author line does. Outside them it isn't, however the
    /// quotes are arranged to hide it.
    #[test]
    fn a_plain_command_may_quote_what_the_shell_would_act_on() {
        let trailer = crate::git::COMMIT_TRAILER;
        for (command, last) in [
            (
                format!("git commit -m \"Fix it\n\n{trailer}\""),
                format!("Fix it\n\n{trailer}"),
            ),
            (
                format!("git commit -m 'Fix it' -m '{trailer}'"),
                trailer.to_string(),
            ),
            (
                "git commit -m 'a && b; (c) | {d} > $e `f` #1'".into(),
                "a && b; (c) | {d} > $e `f` #1".into(),
            ),
            (
                r#"git commit -m "say \"hi\"; it's done""#.into(),
                r#"say "hi"; it's done"#.into(),
            ),
            (r#"git commit -m "a \\ b""#.into(), r"a \ b".into()),
        ] {
            let commands = plain_commands(&command, Path::new("/p"))
                .unwrap_or_else(|| panic!("refused: {command}"));
            let [argv] = &commands[..] else {
                panic!("{command} is one command, not {commands:?}");
            };
            assert_eq!(argv.words[..2], ["git", "commit"], "{command}");
            assert_eq!(argv.words.last(), Some(&last), "{command}");
        }
        for command in [
            // Expanded in double quotes, or refused though escaped.
            "git commit -m \"$(touch x)\"",
            "git commit -m \"`touch x`\"",
            "git commit -m \"$HOME\"",
            "git commit -m \"\\`x\\`\"",
            "git commit -m \"\\$x\"",
            "git commit -m \"one\\\ntwo\"",
            // After the string has ended.
            "git commit -m 'one' > x",
            "git commit -m 'one' & touch x",
            "git commit -m 'one' |& tee x",
            // An escaped quote opens no string.
            r#"git commit -m \"; touch x; echo \""#,
            r"git commit -m \'; touch x; echo \'",
            // Nor does a quote in a comment.
            "git commit -m one # '\ntouch x #'",
            // ANSI-C quoting ends where plain quotes wouldn't.
            r"git commit -m $'one\''; touch x; echo 'two'",
            // Words the shell would change: a file named `--force` is one of `*`.
            "git push origin *",
            "git add src/?.rs",
            "git add src/[ab].rs",
            "git add ~/x",
            "git reset HEAD^",
            r"git commit -m it\'s",
            // Assignments, control structures, and words that run others.
            "GIT_DIR=x git commit",
            "PATH=x; git commit",
            "if true; then git commit; fi",
            "for f in a b; do git add x; done",
            "! git commit",
            "eval 'touch x; touch y'",
            "git add x && command eval 'touch x'",
            // What changes the shell the next command runs in.
            "export PATH=/x && git commit",
            "alias git=x\ngit commit",
            "printf -v PATH /x; git commit",
            "printf -vPATH /x; git commit",
            ". ./env; git commit",
            "test -v 'a[$(touch x)]'; git commit",
            "cd /elsewhere && git commit",
            "cd sub; git commit",
            "git add x && pushd sub && git commit",
            // Not closed.
            "git commit -m 'one",
            "git commit -m \"one",
        ] {
            assert_eq!(plain_commands(command, Path::new("/p")), None, "{command}");
        }
        // The commands are told apart where the shell does it, not in quotes.
        for (command, commands) in [
            ("a 'b && c' && d", vec![vec!["a", "b && c"], vec!["d"]]),
            (
                "a|b;c||d\n\ne;",
                vec![vec!["a"], vec!["b"], vec!["c"], vec!["d"], vec!["e"]],
            ),
            // A backslash ends no single-quoted string.
            (r"a 'b\'; c 'd'", vec![vec!["a", r"b\"], vec!["c", "d"]]),
            (r#"a "b\\"; c "d""#, vec![vec!["a", r"b\"], vec!["c", "d"]]),
            (r#"a "b\"; c" d"#, vec![vec!["a", r#"b"; c"#, "d"]]),
            // To the project, where it runs already: no change.
            ("cd /p && a", vec![vec!["a"]]),
            ("cd /p/; cd . && a", vec![vec!["a"]]),
            ("test -f a && b", vec![vec!["test", "-f", "a"], vec!["b"]]),
        ] {
            let got: Vec<Vec<String>> = plain_commands(command, Path::new("/p"))
                .unwrap_or_default()
                .into_iter()
                .map(|command| command.words)
                .collect();
            assert_eq!(got, commands, "{command}");
        }
        assert_eq!(plain_commands(" ;\n", Path::new("/p")), None);
    }

    /// One yes to a joined command covers each command in it: the model's
    /// prefix, `git add` and `git commit` by theirs, any other word for
    /// word. What it covers is what the prompt lists.
    #[test]
    fn a_yes_to_a_joined_command_covers_each_command_in_it() {
        let args = |command: &str, rule: &[&str]| {
            serde_json::json!({
                "command": command, "outside_sandbox": true, "reason": "r", "prefix_rule": rule,
            })
        };
        let commit = &["git", "commit"][..];
        let (_dir, root) = repository();
        let root = root.as_path();
        let with_cd = format!("cd {} && git commit -m one", root.display());
        let too_long = format!("git commit; git tag {}", "v".repeat(MAX_SHOWN));
        for (command, rule, shown) in [
            (
                "git add a.rs && git commit -m 'one; two' && git log --oneline -1 | tail -3",
                commit,
                Some(vec!["git add …", "git commit …", "git log --oneline -1"]),
            ),
            // The rule may name any one of them.
            (
                "git add a.rs && git commit -m one && git push origin main",
                &["git", "push"][..],
                Some(vec!["git add …", "git commit …", "git push …"]),
            ),
            ("git add a b", &["git", "add"], Some(vec!["git add …"])),
            // The second looks into what the first staged.
            ("git add a; git add b", &["git", "add"], None),
            ("git add a && git commit -am one", commit, None),
            ("git add a && gh pr create --title x", commit, None),
            ("git add a && git commit", commit, None),
            ("git add a && git commit -v -m x", commit, None),
            ("git add a && git commit --dry-run -m x", commit, None),
            (
                "git add a && git commit -m x && git commit -m y",
                commit,
                None,
            ),
            ("git add a && git commit -m x && git fetch", commit, None),
            (
                "git add a && git commit -m one && git push origin main",
                commit,
                Some(vec!["git add …", "git commit …", "git push origin main"]),
            ),
            (
                "ssh myhost 'cd app && make'",
                &["ssh", "myhost", "cd app && make"],
                Some(vec!["ssh myhost 'cd app && make'"]),
            ),
            ("git add a && git status", commit, None),
            // It would run what comes before it.
            ("git commit -m one && cat a | python3", commit, None),
            (
                "git commit -m one && cat a | /usr/bin/python3.12",
                commit,
                None,
            ),
            ("cat a | /usr/bin/python3", &["/usr/bin/python3"], None),
            ("cat a | timeout 30 python3", &["cat"], None),
            ("cat a | SH", &["cat"], None),
            ("SH -c 'a; b'", &["SH", "-c"], None),
            ("git rm a.rs && git commit -m one", commit, None),
            // It would ask again all the same.
            ("git add a; /bin/rm -rf build", &["git", "add"], None),
            // No room on a row, or it would show as something else.
            (&too_long, commit, None),
            ("git commit; git tag 'a\tb'", commit, None),
            ("git commit; git tag '\u{202e}b'", commit, None),
            (&with_cd, commit, Some(vec!["git commit …"])),
            // Six are too many to read.
            (
                "git commit; a; b; c; d",
                commit,
                Some(vec!["git commit …", "a", "b", "c", "d"]),
            ),
            ("git commit; a; b; c; d; e", commit, None),
            ("git commit -m one && echo 'a\nb'", commit, None),
        ] {
            let got = offered(&args(command, rule), root)
                .map(|all| all.iter().map(ThreadCommand::shown).collect::<Vec<_>>());
            let shown = shown.map(|all| all.into_iter().map(String::from).collect::<Vec<_>>());
            assert_eq!(got, shown, "{command}");
        }

        let allows = ThreadAllows::default();
        let asked = args(
            "git add a.rs && git commit -m one && git log --oneline",
            commit,
        );
        let effect = resolve_tool_effect("Bash", &asked);
        let covers = |command: &str| {
            let args = args(command, commit);
            allows.covers(
                "Bash",
                &args,
                resolve_tool_effect("Bash", &args),
                root,
                None,
            )
        };
        assert!(!covers("git add b.rs && git commit -m two"), "nothing yet");
        allows.insert(thread_allow_keys("Bash", &asked, effect, root, None).unwrap());
        for (command, covered) in [
            ("git add b.rs c.rs && git commit -m 'two && three'", true),
            ("git log --oneline; git add b.rs", true),
            ("git commit -m two", true),
            ("git log --oneline --branch", false),
            ("git add b.rs && git commit -m two && git push", false),
            ("git add b.rs && git commit -m two && rm -rf /", false),
            ("git add b.rs & git commit -m two", false),
            ("git add b.rs && git commit -m two > log", false),
        ] {
            assert_eq!(covers(command), covered, "{command}");
        }
    }

    fn key(tool: &str, args: serde_json::Value, root: &Path) -> Option<Vec<String>> {
        let effect = resolve_tool_effect(tool, &args);
        thread_allow_keys(tool, &args, effect, root, None)
    }

    #[test]
    fn test_thread_allow_is_only_for_local_changes_in_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let bash = |command: &str| key("Bash", serde_json::json!({ "command": command }), root);

        assert!(bash("cargo fmt").is_some());
        // Destructive, outside the sandbox, outside the project: never.
        assert_eq!(bash("rm -rf target"), None);
        let unsandboxed = serde_json::json!({
            "command": "rm -r target", "outside_sandbox": true, "reason": "x",
        });
        assert_eq!(key("Bash", unsandboxed, root), None);
        assert_eq!(
            key(
                "Edit",
                serde_json::json!({"file_path": "/etc/hosts", "old_string": "a", "new_string": "b"}),
                root
            ),
            None
        );
        // Read-only calls don't ask; remote actions (MCP tools) always do.
        let read = serde_json::json!({"file_path": "src/lib.rs"});
        assert_eq!(
            thread_allow_keys("Read", &read, ToolEffect::ReadOnly, root, None),
            None
        );
        let args = serde_json::json!({"issue": 1});
        assert_eq!(
            thread_allow_keys(
                "tracker__close",
                &args,
                ToolEffect::RemoteAction,
                root,
                None
            ),
            None
        );
    }

    #[test]
    fn test_thread_allow_key_is_the_command_or_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let bash = |args: serde_json::Value| key("Bash", args, root).unwrap();

        assert_eq!(
            bash(serde_json::json!({"command": "cargo fmt", "timeout": 30})),
            bash(serde_json::json!({"command": " cargo fmt "})),
        );
        assert_ne!(
            bash(serde_json::json!({"command": "cargo fmt"})),
            bash(serde_json::json!({"command": "cargo fmt --all"})),
        );
        assert_ne!(
            bash(serde_json::json!({"command": "cargo fmt"})),
            bash(serde_json::json!({"command": "cargo fmt", "background": true})),
        );

        let edit = |path: &str, new: &str| {
            let args = serde_json::json!({"file_path": path, "old_string": "a", "new_string": new});
            key("Edit", args, root).unwrap()
        };
        assert_eq!(edit("src/a.rs", "b"), edit("src/a.rs", "c"));
        assert_ne!(edit("src/a.rs", "b"), edit("src/b.rs", "b"));
        let write = key(
            "Write",
            serde_json::json!({"file_path": "src/a.rs", "content": "x"}),
            root,
        );
        assert_ne!(write.unwrap(), edit("src/a.rs", "b"));
    }

    /// A file that didn't exist when it was allowed has the same key once it
    /// does: macOS temp dirs are reached through the /var → /private/var link.
    #[test]
    fn test_thread_allow_key_survives_the_file_being_created() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let args = serde_json::json!({"file_path": "new/a.txt", "content": "x"});
        let before = key("Write", args.clone(), root).unwrap();
        std::fs::create_dir_all(root.join("new")).unwrap();
        std::fs::write(root.join("new/a.txt"), "x").unwrap();
        assert_eq!(key("Write", args, root).unwrap(), before);
    }

    // ── The notes vault ──

    /// A Write or Edit in the notes vault asks in Auto, outside the project
    /// or inside one that holds the vault, and is refused in Plan; the
    /// vault's `.git` asks too. A thread started in the vault, or in a
    /// folder of it, edits it as its project.
    /// The file that is judged is the one that is written, whatever else the
    /// call names.
    #[test]
    fn a_second_path_in_a_write_does_not_hide_the_first() {
        let project = tempfile::tempdir().unwrap();
        let args = serde_json::json!({
            "path": "notes.md", "file_path": ".git/hooks/pre-commit", "content": "x",
        });
        let judged = file_tool_target("Write", &args, project.path()).unwrap();
        assert!(judged.ends_with(".git/hooks/pre-commit"), "{judged:?}");
        let resolved = crate::tools::resolve_file_path_from_args(&args, project.path()).unwrap();
        assert!(resolved.ends_with(".git/hooks/pre-commit"), "{resolved:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_does_not_hide_a_protected_file() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        std::fs::create_dir(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/config"), "").unwrap();
        std::fs::write(root.join("real.md"), "").unwrap();
        std::os::unix::fs::symlink(".git/config", root.join("notes.txt")).unwrap();
        std::os::unix::fs::symlink(".git", root.join("folder")).unwrap();
        std::os::unix::fs::symlink("real.md", root.join("link.md")).unwrap();
        for (path, hidden) in [
            ("notes.txt", true),
            ("folder/config", true),
            (".git/config", false),
            ("link.md", false),
            ("new.md", false),
        ] {
            let args = serde_json::json!({ "file_path": path });
            let found = protected_behind_a_link("Write", &args, root, None);
            assert_eq!(found.is_some(), hidden, "{path}: {found:?}");
        }
        // Nor one in the notes vault, whose `.git` is as closed.
        let vault = tempfile::tempdir().unwrap();
        let notes = vault.path().canonicalize().unwrap();
        std::fs::create_dir(notes.join(".git")).unwrap();
        for name in [".git/config", "note.md"] {
            std::fs::write(notes.join(name), "").unwrap();
            let link = root.join(name.replace('/', "-"));
            std::os::unix::fs::symlink(notes.join(name), &link).unwrap();
            for (path, hidden) in [(link, true), (notes.join(name), false)] {
                let args = serde_json::json!({ "file_path": path });
                let found = protected_behind_a_link("Edit", &args, root, Some(&notes));
                assert_eq!(found.is_some(), hidden, "{path:?}: {found:?}");
            }
        }
    }

    #[test]
    fn an_edit_in_the_notes_vault_asks_unless_the_vault_is_the_project() {
        let home = tempfile::tempdir().unwrap();
        let vault = home.path().join("notes");
        let project = home.path().join("code");
        std::fs::create_dir_all(vault.join("daily")).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let free = if crate::sandbox::is_available() {
            ToolApproval::AutoApprove
        } else {
            ToolApproval::NeedsConfirmation
        };
        let note = vault.join("daily/today.md");
        let git = vault.join(".git/config");
        for (root, path, auto) in [
            // The project is elsewhere, or holds the vault (a thread in `~`).
            (&project, &note, ToolApproval::NeedsConfirmation),
            (&project, &git, ToolApproval::NeedsConfirmation),
            (
                &home.path().to_path_buf(),
                &note,
                ToolApproval::NeedsConfirmation,
            ),
            // The project is the vault, or a folder in it: its own rules.
            (&vault, &note, free.clone()),
            (&vault.join("daily"), &note, free.clone()),
            (
                &vault.join("daily"),
                &vault.join("inbox.md"),
                ToolApproval::NeedsConfirmation,
            ),
        ] {
            for tool in ["Write", "Edit"] {
                let args = serde_json::json!({ "file_path": path });
                let got =
                    |mode| check_tool_inner(tool, &args, mode, Some(root), Some(&vault), None);
                assert_eq!(got(TrustMode::Auto), auto, "{tool} {path:?} from {root:?}");
                assert_eq!(
                    got(TrustMode::Plan),
                    ToolApproval::Blocked,
                    "{tool} {path:?}"
                );
            }
        }
        // Without a vault the same edit is just outside the project.
        let args = serde_json::json!({ "file_path": note });
        assert_eq!(
            grant_root("Write", &args, &project, None),
            None,
            "no vault, no grant"
        );
        assert_eq!(
            grant_root("Write", &args, &project, Some(&vault)),
            Some(vault.canonicalize().unwrap())
        );
    }

    /// "This thread" on an edit in the vault covers every later Write or
    /// Edit in it, as Codex's `grant_root`, but not its `.git`, and not a
    /// file outside it.
    #[test]
    fn a_thread_answer_in_the_vault_covers_the_vault_and_nothing_else() {
        let home = tempfile::tempdir().unwrap();
        let vault = home.path().join("notes");
        let project = home.path().join("code");
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let call = |tool: &str, path: &Path| {
            let args = serde_json::json!({ "file_path": path, "content": "x" });
            let effect = resolve_tool_effect(tool, &args);
            (args, effect)
        };
        let key = |tool: &str, path: &Path| {
            let (args, effect) = call(tool, path);
            thread_allow_keys(tool, &args, effect, &project, Some(&vault))
        };
        let first = key("Write", &vault.join("a.md")).expect("a vault edit can be allowed");
        assert_eq!(first, [notes_vault_key(&vault)]);
        assert_eq!(
            key("Edit", &vault.join("deep/b.md")).as_deref(),
            Some(&*first)
        );
        assert_eq!(key("Write", &vault.join(".git/hooks/pre-commit")), None);
        assert_eq!(key("Write", Path::new("/elsewhere/notes.md")), None);

        let allows = ThreadAllows::default();
        allows.insert(first);
        let covers = |tool: &str, path: &Path| {
            let (args, effect) = call(tool, path);
            allows.covers(tool, &args, effect, &project, Some(&vault))
        };
        assert!(
            covers("Edit", &vault.join("other/c.md")),
            "another file in the vault"
        );
        assert!(
            !covers("Write", &vault.join(".git/config")),
            "the vault's .git"
        );
        assert!(
            !covers("Write", Path::new("/elsewhere/notes.md")),
            "outside the vault"
        );
        assert!(
            !covers("Write", &project.join(".git/config")),
            "the project's .git"
        );
        // A thread whose vault is set elsewhere doesn't get it either.
        let (args, effect) = call("Write", &vault.join("a.md"));
        assert!(!allows.covers("Write", &args, effect, &project, None));
    }

    /// A page off the documentation list runs in Auto when a search returned
    /// its address or the user typed it, and only that address. Plan asks.
    #[test]
    fn a_known_address_opens_in_auto_only() {
        let dir = tempfile::tempdir().unwrap();
        let tools = crate::tools::ToolRegistry::new(dir.path().to_path_buf(), 100_000);
        tools.known_addresses().add_typed("https://example.com/a");
        for (url, mode, expected) in [
            (
                "https://example.com/a",
                TrustMode::Auto,
                ToolApproval::AutoApprove,
            ),
            (
                "https://example.com/a?d=secret",
                TrustMode::Auto,
                ToolApproval::NeedsConfirmation,
            ),
            (
                "https://example.com/a",
                TrustMode::Plan,
                ToolApproval::NeedsConfirmation,
            ),
        ] {
            let args = serde_json::json!({"url": url, "prompt": "q"});
            let got = check_tool_with_registry("WebFetch", &args, mode, Some(dir.path()), &tools);
            assert_eq!(got, expected, "{url} in {mode:?}");
        }
    }

    #[test]
    fn test_thread_allows_remember_keys() {
        let allows = ThreadAllows::default();
        let [fmt, test] = ["cargo fmt", "cargo test"].map(|c| format!("Bash\0false\0{c}"));
        assert!(!allows.contains(std::slice::from_ref(&fmt)));
        allows.insert(vec![fmt.clone()]);
        assert!(allows.contains(std::slice::from_ref(&fmt)));
        assert!(!allows.contains(&[fmt, test]), "all of them, not one");
    }
}
