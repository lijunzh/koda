//! A skill's tool scope.
//!
//! When a skill with `allowed_tools` is activated, a call to any other tool
//! (but the meta-tools below) is refused until the turn ends or another
//! skill takes over. This is the "hard enforcement" counterpart to the
//! prompt hint in `activate_skill()`.
//!
//! The tools offered to the model stay the same. The tool list leads every
//! request, so sending a shorter one while a scope is active lost the
//! prompt cache for the whole conversation when the scope started and again
//! when it ended. Neither peer changes its list for a skill: Codex's skills
//! name no tools, and Claude Code's `allowed-tools` pre-approves the tools
//! it names. A scope that refuses calls is Koda's own.
//!
//! ## How it works
//!
//! 1. The inference loop creates a `SkillToolScope` (initially empty).
//! 2. After each tool dispatch round, if an `ActivateSkill` call was made,
//!    the loop calls `update_from_tool_calls()` with the tool call names
//!    and args.
//! 3. `SkillToolScope` inspects the skill registry to check if the
//!    activated skill has `allowed_tools`.
//! 4. From then on, `check_tool_call()` refuses a call outside the scope
//!    with a result that names the tools the skill allows.
//!
//! ## Meta-tools
//!
//! These tools are always allowed regardless of scope, so the model
//! can switch skills, delegate, ask the user for help, or manage its
//! own background work even when scoped to a restricted tool set:
//!
//! - `ActivateSkill`, `ListSkills`
//! - `ListAgents`, `InvokeAgent`, `SpawnAgent`
//! - `AskUser`
//!
//! ## Lifecycle
//!
//! - Activating a skill with `allowed_tools` → scope is set
//! - Activating a skill without `allowed_tools` → scope is cleared
//! - No `ActivateSkill` call → scope unchanged

use crate::skills::SkillRegistry;

/// Tools that are always available regardless of skill scope.
///
/// These let the model switch skills, delegate, ask the user for
/// help, or manage its own background work even when scoped to a
/// restricted tool set.
///
/// Pre-#1325 Phase 5b this list also included `ListBackgroundTasks` /
/// `CancelTask` / `WaitTask`, and later the mailbox's `SendMessage` and
/// `WaitForMail`; all five were retired. `SendMessage` returned for
/// background agents, with no mailbox.
const META_TOOLS: &[&str] = &[
    "ActivateSkill",
    "ListSkills",
    "ListAgents",
    "InvokeAgent",
    // #1325 Phase 5a: SpawnAgent is the codex v2 peer-spawn shape;
    // always available so skill-scoped agents can spawn sub-agents
    // without listing it in every manifest (same rationale as InvokeAgent).
    "SpawnAgent",
    // Reaches the background agents InvokeAgent started.
    "SendMessage",
    "AskUser",
    // The turn's next-step box, whatever skill is active.
    "WrapUp",
];

/// Tracks the active skill's tool scope during an inference loop.
///
/// Created once per `inference_loop` invocation. Updated after each
/// tool dispatch round.
#[derive(Debug, Default)]
pub struct SkillToolScope {
    /// Tool names allowed by the active skill, or `None` for unrestricted.
    allowed: Option<Vec<String>>,
}

impl SkillToolScope {
    /// Create a new unrestricted scope.
    pub fn new() -> Self {
        Self { allowed: None }
    }

    /// Check tool calls for `ActivateSkill` and update the scope accordingly.
    ///
    /// Call this after each tool dispatch round with the names and args
    /// of all tool calls from that round.
    pub fn update_from_tool_calls(
        &mut self,
        tool_calls: &[(String, serde_json::Value)],
        registry: &SkillRegistry,
    ) {
        for (name, args) in tool_calls {
            if name == "ActivateSkill"
                && let Some(skill_name) = args.get("skill_name").and_then(|v| v.as_str())
                && let Some(skill) = registry.get(skill_name)
            {
                if skill.meta.allowed_tools.is_empty() {
                    self.allowed = None;
                } else {
                    self.allowed = Some(skill.meta.allowed_tools.clone());
                }
            }
        }
    }

    /// Whether the scope is currently restricting tools.
    pub fn is_active(&self) -> bool {
        self.allowed.is_some()
    }

    /// Check if a tool call is allowed under the current scope.
    ///
    /// Returns `None` if allowed, or `Some(error_message)` if blocked.
    pub fn check_tool_call(&self, tool_name: &str) -> Option<String> {
        match &self.allowed {
            None => None,
            Some(allowed) => {
                if allowed.iter().any(|t| t == tool_name) || META_TOOLS.contains(&tool_name) {
                    None
                } else {
                    Some(format!(
                        "Tool '{tool_name}' is not allowed by the active skill scope. \
                         Allowed tools: {}. \
                         Use ActivateSkill to switch to a different skill.",
                        allowed.join(", ")
                    ))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::{Skill, SkillMeta, SkillSource};

    fn make_registry() -> SkillRegistry {
        let mut registry = SkillRegistry::default();
        // Scoped skill
        registry.insert(Skill {
            meta: SkillMeta {
                name: "scoped".to_string(),
                description: "Scoped".to_string(),
                tags: vec![],
                when_to_use: None,
                allowed_tools: vec!["Read".to_string(), "Grep".to_string()],
                user_invocable: true,
                argument_hint: None,
                source: SkillSource::BuiltIn,
                path: None,
            },
            content: "scoped content".to_string(),
        });
        // Unscoped skill
        registry.add_builtin("unscoped", "Unscoped", None, "unscoped content");
        registry
    }

    #[test]
    fn a_scoped_skill_refuses_other_tools_and_keeps_the_meta_tools() {
        let registry = make_registry();
        let mut scope = SkillToolScope::new();
        assert!(!scope.is_active());
        assert!(scope.check_tool_call("Write").is_none());

        let calls = vec![(
            "ActivateSkill".to_string(),
            serde_json::json!({"skill_name": "scoped"}),
        )];
        scope.update_from_tool_calls(&calls, &registry);

        assert!(scope.is_active());
        for allowed in ["Read", "Grep", "ActivateSkill", "ListSkills"] {
            assert!(scope.check_tool_call(allowed).is_none(), "{allowed}");
        }
        for refused in ["Write", "Bash"] {
            let message = scope.check_tool_call(refused).expect(refused);
            assert!(message.contains("Read, Grep"), "{message}");
        }
    }

    #[test]
    fn test_activate_unscoped_skill_clears_scope() {
        let registry = make_registry();
        let mut scope = SkillToolScope::new();

        // First activate scoped
        scope.update_from_tool_calls(
            &[(
                "ActivateSkill".to_string(),
                serde_json::json!({"skill_name": "scoped"}),
            )],
            &registry,
        );
        assert!(scope.is_active());

        // Then activate unscoped — scope should clear
        scope.update_from_tool_calls(
            &[(
                "ActivateSkill".to_string(),
                serde_json::json!({"skill_name": "unscoped"}),
            )],
            &registry,
        );
        assert!(!scope.is_active());
    }

    #[test]
    fn test_check_tool_call_allowed() {
        let registry = make_registry();
        let mut scope = SkillToolScope::new();
        scope.update_from_tool_calls(
            &[(
                "ActivateSkill".to_string(),
                serde_json::json!({"skill_name": "scoped"}),
            )],
            &registry,
        );

        assert!(scope.check_tool_call("Read").is_none());
        assert!(scope.check_tool_call("Grep").is_none());
        assert!(scope.check_tool_call("ActivateSkill").is_none()); // meta
        assert!(scope.check_tool_call("AskUser").is_none()); // meta
        // SpawnAgent is meta so a skill-scoped agent can still delegate
        // to sub-agents. Pre-#1325 Phase 5b this block also pinned
        // `ListBackgroundTasks` / `CancelTask` / `WaitTask` (#996
        // Phase G) — those tools were retired in 5b.
        assert!(scope.check_tool_call("SpawnAgent").is_none());

        let err = scope.check_tool_call("Write");
        assert!(err.is_some());
        assert!(err.unwrap().contains("not allowed"));
    }

    #[test]
    fn test_no_scope_allows_everything() {
        let scope = SkillToolScope::new();
        assert!(scope.check_tool_call("Write").is_none());
        assert!(scope.check_tool_call("Bash").is_none());
        assert!(scope.check_tool_call("anything").is_none());
    }

    #[test]
    fn test_unknown_skill_preserves_scope() {
        let registry = make_registry();
        let mut scope = SkillToolScope::new();

        // Activate scoped first
        scope.update_from_tool_calls(
            &[(
                "ActivateSkill".to_string(),
                serde_json::json!({"skill_name": "scoped"}),
            )],
            &registry,
        );
        assert!(scope.is_active());

        // Try activating non-existent skill — scope should not change
        scope.update_from_tool_calls(
            &[(
                "ActivateSkill".to_string(),
                serde_json::json!({"skill_name": "nope"}),
            )],
            &registry,
        );
        assert!(scope.is_active());
    }

    #[test]
    fn test_non_activate_calls_ignored() {
        let registry = make_registry();
        let mut scope = SkillToolScope::new();
        scope.update_from_tool_calls(
            &[(
                "Read".to_string(),
                serde_json::json!({"file_path": "foo.rs"}),
            )],
            &registry,
        );
        assert!(!scope.is_active());
    }
}
