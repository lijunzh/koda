//! Sub-agent invocation and discovery tools.
//!
//! Exposes `InvokeAgent` and `ListAgents` as tools the LLM can call.
//! `SpawnAgent` (the codex-v2 peer-spawn shape) is a synonym defined
//! in `tools/spawn_agent.rs`; both names route through the same
//! dispatch path. Actual sub-agent execution is handled by the event
//! loop since it needs access to config, DB, and the provider.
//!
//! ## Usage patterns
//!
//! - **Delegate a task**: `InvokeAgent { agent_name: "task", prompt: "write tests for auth.rs" }`
//! - **Use a specialist**: `InvokeAgent { agent_name: "explore", prompt: "find all error handling" }`
//! - **Fork context**: `InvokeAgent { agent_name: "fork", prompt: "..." }`
//!   (inherits parent's full conversation)
//!
//! All sub-agents run **synchronously** as tool delegations. The
//! `InvokeAgent` tool BLOCKS until the sub-agent's loop completes
//! and returns the sub-agent's final answer as the tool result —
//! the same shape as any other tool call. Multiple `InvokeAgent`
//! calls in the same assistant message fan out concurrently on the
//! dispatch path; that's the supported scale-out pattern.
//!
//! `agent_name` is **required** — see #1232 §5 for rationale. The
//! `background:bool` flag was removed in #1163 (Lean A); #1366
//! removed the bg-spawn dispatch path itself in favor of sync
//! delegation, matching Codex's ExecCell semantics and Gemini-CLI's
//! `SubagentGroupDisplay` model.
//!
//! ## Delegation is opt-in (2026-11-06)
//!
//! The model delegates only when the user, a skill or the project's
//! instructions ask for it, as Codex does and as Claude Code does on
//! its Pro plan. Left to its own judgement, a local model that
//! delegated passed 47% of its eval runs and hit the time limit in
//! 50%, against 72% and 13% for runs that didn't; Haiku delegated in
//! 3 of 559 runs. The tool stays, the prompt stops recommending it.

use crate::providers::ToolDefinition;
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;

/// Return tool definitions for the LLM.
pub fn definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "InvokeAgent".to_string(),
            description: "Delegate a task to a sub-agent and get its final answer back as the tool result.

By default the call BLOCKS until the sub-agent finishes \u{2014} same shape as any other tool. \
When this tool returns, `output` IS the sub-agent's final answer; act on it directly.

EXECUTION MODEL

- By default sub-agents run **synchronously** on your task. Dispatching one pauses \
  your reasoning until the sub-agent's loop completes; you resume with its final \
  output as the tool result.
- `run_in_background: true` returns the agent's id at once; you are told when it \
  finishes. Don't wait or poll. `SendMessage` reaches it; `TaskStop` stops it.
- `SpawnAgent` is an alias for `InvokeAgent` with a codex-compatible argument \
  shape (`task_name` + `message` instead of `agent_name` + `prompt`). Same \
  dispatch path, same execution model. Use whichever your skill manifest \
  exposes.
- Emit multiple `InvokeAgent` calls in the same assistant message to fan out \
  N agents in parallel. The dispatcher runs them concurrently on the same \
  turn; each write-capable agent gets its own isolated workspace, so \
  parallel write-agents cannot trample each other. Use this when fan-out \
  is genuinely useful \u{2014} a single sub-agent invocation is just a function \
  call with extra context isolation.
- `agent_name='fork'` inherits your full conversation context. Useful when \
  the sub-agent needs everything you've already loaded.

WHEN TO USE InvokeAgent

- Only when the user, a skill or the project's instructions ask you to delegate \
  or name one of the available agents. Delegation is opt-in: left to yourself, do \
  the work directly, however many files it touches.

AGENT SELECTION

- For read-only exploration / search / analysis, use `explore` (faster, cheaper, no isolated workspace)
- For implementation that needs file writes, use `task` (general-purpose worker)
- Sub-agents write in the project, so give each one files no other is touching, and don't edit those files yourself until it returns
- An agent with `isolation: worktree` works on a branch instead, and its result names the branch

WHEN NOT TO USE InvokeAgent

- Nobody asked for a sub-agent
- The task requires real-time back-and-forth with the user (sub-agents have no way to ask questions; AskUser is filtered from their tool set)

KEY RULES

- Sub-agent activity is HIDDEN from the user's transcript by default. The user sees \
  a one-line summary on completion (or the full output on failure). You must \
  summarize sub-agent results in your own reply if the user needs to see them.
- Sub-agents CANNOT spawn other sub-agents. Plan all fan-out at this level; \
  the `InvokeAgent` tool is filtered from every sub-agent's tool set.
- Identical blocking (agent_name, prompt) pairs hit a cache and skip the LLM call. \
  Cheap to retry idempotent tasks; no need to memoize yourself.
- A tool result starting with '[ERROR: sub-agent ...]' or 'Error invoking \
  sub-agent: ...' is a structural failure (workspace setup, isolation issue, \
  pre-flight bail), not a model answer. Re-strategize rather than treat as \
  content.
- Always write a clear, self-contained prompt \u{2014} the sub-agent hasn't seen \
  your conversation. Include specific file paths, function names, and success criteria.
- `agent_name` is REQUIRED. Pick a specialist from the 'Available Sub-Agents' \
  list in your system prompt (typically: explore, task). Use \
  `fork` to inherit the full parent context."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "agent_name": {
                        "type": "string",
                        "description": "REQUIRED. Name of the sub-agent to dispatch to. \
                            Pick a specialist from the 'Available Sub-Agents' list in your system \
                            prompt \u{2014} commonly `explore` (read-only search/analysis) or \
                            `task` (general-purpose worker, full write access). Use `fork` to \
                            inherit the full parent conversation context.\n\n\
                            **#1232 \u{00a7}5**: this field is required \u{2014} there is no default. \
                            Pre-fix the field silently defaulted to `task`, so every InvokeAgent \
                            call routed to the generic worker even when the model's prompt was \
                            written for a specialist (\"Rust code architect\", \"security \
                            specialist\", etc.). Forcing the choice surfaces routing intent at \
                            the call site (Zen of Python: explicit is better than implicit)."
                    },
                    "prompt": {
                        "type": "string",
                        "description": "The task to delegate to the sub-agent"
                    },
                    "run_in_background": {
                        "type": "boolean",
                        "description": "Return at once; you are told when it finishes."
                    }
                },
                "required": ["agent_name", "prompt"]
            }),
        },
        ToolDefinition {
            name: "ListAgents".to_string(),
            description: "List available sub-agents. Use detail=true to see system prompts."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "detail": {
                        "type": "boolean",
                        "description": "Show full system prompts"
                    }
                }
            }),
        },
    ]
}

/// Agent info from discovery: name, description, source, and optionally the full prompt.
pub struct AgentInfo {
    /// Agent name (used in `InvokeAgent` tool calls).
    pub name: String,
    /// One-line description shown in `ListAgents` output.
    pub description: String,
    /// Discovery source: `"built-in"`, `"user"`, or `"project"`.
    pub source: &'static str,
    /// Full system prompt content.
    pub system_prompt: String,
}

/// Discover all agents from all sources, with project > user > built-in
/// priority; the user's are in `koda_home` ([`crate::config::agent_dirs`]).
pub fn discover_all_agents(project_root: &Path, koda_home: Option<&Path>) -> Vec<AgentInfo> {
    let mut agents: HashMap<String, AgentInfo> = HashMap::new();

    // 1. Built-in agents (lowest priority)
    for (name, config) in crate::config::KodaConfig::builtin_agents() {
        // Skip `default` — it's the main agent, not a sub-agent.
        // (Pre-#1232 §5 there was also no "omitted agent_name" path
        // routing here — dispatch now requires the field.)
        if name == "default" {
            continue;
        }
        // **#1232 §5 (drive-by)**: prefer the explicit `description`
        // field over the heuristic `extract_description(system_prompt)`.
        // The built-in JSONs (`explore`, `task`)
        // all carry rich, model-facing one-liners in their
        // `description` fields, but pre-fix this branch ignored them
        // and showed the heuristic's first-sentence guess instead
        // (often "You are a ..."). The disk-load branch in
        // `load_agents_from_dir` already does this fallback dance
        // — this aligns the built-in branch to match.
        let description = config
            .description
            .as_deref()
            .filter(|d| !d.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| extract_description(&config.system_prompt));
        agents.insert(
            name.clone(),
            AgentInfo {
                name,
                description,
                source: "built-in",
                system_prompt: config.system_prompt,
            },
        );
    }

    // 2. The user's, then the project's, each overriding what came before
    //    (`KodaConfig::agent_file` looks them up in the opposite order).
    for (dir, source) in crate::config::agent_dirs(project_root, koda_home) {
        load_agents_from_dir(&dir, source, &mut agents);
    }

    let mut result: Vec<AgentInfo> = agents.into_values().collect();
    result.sort_by(|a, b| a.name.cmp(&b.name));
    result
}

/// Load agents from a directory into the map (later calls override earlier).
fn load_agents_from_dir(dir: &Path, source: &'static str, agents: &mut HashMap<String, AgentInfo>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(agent_name) = name.strip_suffix(".json") else {
            continue;
        };
        // `default` and `koda` are reserved names for the main agent
        // identity — they are NOT sub-agents and must not appear in
        // discovery output (the `/agents` listing, the prompt's
        // `## Available Sub-Agents` section, or `InvokeAgent` dispatch).
        // Pre-#1098, the prompt builder filtered both names locally;
        // now that all callers route through `discover_all_agents`,
        // the filter belongs here.
        if agent_name == "default" || agent_name == "koda" {
            continue;
        }
        // A file whose name can't be an agent's can't be invoked either.
        if !crate::config::is_valid_agent_name(agent_name) {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let Ok(config) = serde_json::from_str::<serde_json::Value>(&content) else {
            continue;
        };
        let prompt = config["system_prompt"].as_str().unwrap_or("").to_string();
        // Prefer the JSON's explicit `description` field over the
        // heuristic that scrapes the system_prompt. Agent authors
        // who took the trouble to write an explicit description
        // (e.g. for sub-agent dispatch hints to the model) deserve
        // to have it honored. The heuristic is a fallback for agents
        // that don't supply one.
        let description = config["description"]
            .as_str()
            .map(str::to_string)
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| extract_description(&prompt));
        agents.insert(
            agent_name.to_string(),
            AgentInfo {
                name: agent_name.to_string(),
                description,
                source,
                system_prompt: prompt,
            },
        );
    }
}

/// Return agent list data for display (used by /agent command and ListAgents tool).
///
/// Returns a list of `(name, description, source)` tuples.
/// The client is responsible for formatting/coloring.
pub fn list_agents(project_root: &Path, koda_home: Option<&Path>) -> Vec<(String, String, String)> {
    discover_all_agents(project_root, koda_home)
        .into_iter()
        .map(|a| {
            (
                a.name.to_string(),
                a.description.to_string(),
                a.source.to_string(),
            )
        })
        .collect()
}

/// Format detailed agent list (for ListAgents with detail=true).
pub fn list_agents_detail(project_root: &Path, koda_home: Option<&Path>) -> String {
    let agents = discover_all_agents(project_root, koda_home);

    if agents.is_empty() {
        return "No sub-agents configured.".to_string();
    }

    let mut output = String::new();
    for a in &agents {
        output.push_str(&format!("## {} [{}]\n", a.name, a.source));
        // Show first 500 chars of prompt as template reference
        let preview: String = a.system_prompt.chars().take(500).collect();
        output.push_str(&preview);
        if a.system_prompt.len() > 500 {
            output.push_str("\n[...truncated]");
        }
        output.push_str("\n\n");
    }
    output
}

/// Extract a clean one-line description from a system prompt.
/// Looks for "Your job is to ..." or falls back to the first sentence.
fn extract_description(prompt: &str) -> String {
    // Try to find "Your job is to ..." pattern
    if let Some(idx) = prompt.find("Your job is to ") {
        #[expect(
            clippy::string_slice,
            reason = "idx is from find and the pattern is ASCII, so the offset is a char boundary"
        )]
        let rest = &prompt[idx + "Your job is to ".len()..];
        let end = rest.find('.').unwrap_or(rest.floor_char_boundary(80));
        #[expect(
            clippy::string_slice,
            reason = "end is a '.' position or a floor_char_boundary, a char boundary"
        )]
        let desc: String = rest[..end].chars().take(80).collect();
        return capitalize_first(&desc);
    }

    // Try "You are a ..." pattern — extract the role
    if let Some(idx) = prompt.find("You are a ") {
        #[expect(
            clippy::string_slice,
            reason = "idx is from find and the pattern is ASCII, so the offset is a char boundary"
        )]
        let rest = &prompt[idx + "You are a ".len()..];
        let end = rest.find('.').unwrap_or(rest.floor_char_boundary(60));
        #[expect(
            clippy::string_slice,
            reason = "end is a '.' position or a floor_char_boundary, a char boundary"
        )]
        let role: String = rest[..end].chars().take(60).collect();
        return capitalize_first(&role);
    }

    // Fallback: first line, capped
    let first_line = prompt.lines().next().unwrap_or("");
    let capped: String = first_line.chars().take(60).collect();
    capped
}

/// Capitalize the first character of a string.
fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(c) => c.to_uppercase().to_string() + chars.as_str(),
    }
}

// =============================================================
// Tool trait implementations (#1265 item 5, PR-8/N).
//
// `ListAgents` is read-only (it scans the agents directory).
//
// `InvokeAgent` is **special** — it's intercepted by
// `tool_dispatch.rs` before reaching the registry, because it needs
// to spawn a sub-agent (which the registry can't do). The trait
// impl below preserves the pre-#1265 "this branch should not be
// reached in normal flow" failure path: the dispatch fast path
// will only ever invoke this if something has gone seriously
// wrong upstream.
// =============================================================

use crate::tools::{Tool, ToolEffect, ToolExecCtx, ToolResult};
use async_trait::async_trait;

/// `ListAgents` — enumerate sub-agents from project + user dirs.
pub struct ListAgentsTool;

#[async_trait]
impl Tool for ListAgentsTool {
    fn name(&self) -> &'static str {
        "ListAgents"
    }
    fn definition(&self) -> ToolDefinition {
        definitions()
            .into_iter()
            .find(|d| d.name == "ListAgents")
            .expect("agent::definitions() must contain ListAgents")
    }
    fn classify(&self, _args: &serde_json::Value) -> ToolEffect {
        ToolEffect::ReadOnly
    }
    async fn execute(&self, ctx: &ToolExecCtx<'_>, args: &serde_json::Value) -> ToolResult {
        let detail = args["detail"].as_bool().unwrap_or(false);
        let output = if detail {
            list_agents_detail(ctx.project_root, ctx.koda_home)
        } else {
            let agents = list_agents(ctx.project_root, ctx.koda_home);
            if agents.is_empty() {
                "No sub-agents configured.".to_string()
            } else {
                agents
                    .iter()
                    .map(|(name, desc, source)| {
                        if source == "built-in" {
                            format!("  {name} \u{2014} {desc}")
                        } else {
                            format!("  {name} \u{2014} {desc} [{source}]")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        };
        ToolResult {
            output,
            success: true,
            full_output: None,
            images: Vec::new(),
            exit_code: None,
        }
    }
}

/// `InvokeAgent` — intercepted by `tool_dispatch.rs`. This trait
/// impl exists only to make the catalog complete; it preserves the
/// pre-#1265 "this branch should not be reached in normal flow"
/// behavior (success=false with a self-explanatory message).
pub struct InvokeAgentTool;

#[async_trait]
impl Tool for InvokeAgentTool {
    fn name(&self) -> &'static str {
        "InvokeAgent"
    }
    fn definition(&self) -> ToolDefinition {
        definitions()
            .into_iter()
            .find(|d| d.name == "InvokeAgent")
            .expect("agent::definitions() must contain InvokeAgent")
    }
    fn classify(&self, _args: &serde_json::Value) -> ToolEffect {
        // Sub-agents inherit the parent's approval mode; classification
        // here is a placeholder — dispatch never asks.
        ToolEffect::ReadOnly
    }
    async fn execute(&self, _ctx: &ToolExecCtx<'_>, _args: &serde_json::Value) -> ToolResult {
        ToolResult {
            output: "InvokeAgent is handled by the inference loop.".to_string(),
            success: false,
            full_output: None,
            images: Vec::new(),
            exit_code: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Trait invariants (#1265 PR-8) ─────────────────────────

    #[test]
    fn list_agents_tool_metadata() {
        let t = ListAgentsTool;
        assert_eq!(t.name(), "ListAgents");
        assert_eq!(t.definition().name, "ListAgents");
        assert_eq!(
            t.classify(&serde_json::json!({})),
            crate::tools::ToolEffect::ReadOnly,
        );
    }

    /// `InvokeAgent` is intercepted upstream of the registry.
    /// If dispatch ever falls through to the trait impl, it must
    /// preserve the pre-#1265 "should not be reached" failure path:
    /// success=false with the same message verbatim.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn invoke_agent_unreached_path_returns_failure() {
        let t = InvokeAgentTool;
        let tmp = tempfile::tempdir().unwrap();
        let cache = crate::tools::FileReadCache::default();
        let fs = koda_sandbox::fs::LocalFileSystem;
        let caps = crate::output_caps::OutputCaps::for_context(100_000);
        let bg = crate::tools::bg_process::BgRegistry::new();
        let trust = crate::trust::TrustMode::Auto;
        let policy = koda_sandbox::SandboxPolicy::default();
        let skills = crate::skills::SkillRegistry::default();
        let ctx = crate::tools::ToolExecCtx::for_test(
            tmp.path(),
            &cache,
            &fs,
            &caps,
            &bg,
            &trust,
            &policy,
            &skills,
        );
        let r = t.execute(&ctx, &serde_json::json!({})).await;
        assert!(!r.success);
        assert_eq!(r.output, "InvokeAgent is handled by the inference loop.");
    }

    use tempfile::TempDir;

    #[test]
    fn test_definitions_count() {
        let defs = definitions();
        assert_eq!(defs.len(), 2);
        assert_eq!(defs[0].name, "InvokeAgent");
        assert_eq!(defs[1].name, "ListAgents");
    }

    /// Pin the load-bearing pieces of the InvokeAgent description so future
    /// "tighter wording" refactors don't silently drop the bits the model
    /// needs to dispatch correctly. We don't pin exact wording — just the
    /// concepts that have engineering meaning behind them.
    ///
    /// **#1366 phase 1**: koda's sub-agents are now synchronous tool
    /// delegations — dispatch blocks until the sub-agent's loop
    /// completes and returns its final answer as the tool result. The
    /// description must declare that shape clearly so the model doesn't
    /// hallucinate the old async / task_id / mailbox semantics.
    #[test]
    fn test_invoke_agent_description_documents_sync_dispatch_model() {
        let defs = definitions();
        let desc = &defs[0].description;
        // The sync execution model.
        assert!(
            desc.contains("synchronous")
                || desc.contains("synchronously")
                || desc.contains("BLOCKS"),
            "description must declare sub-agents run synchronously / block until done"
        );
        // The tool result IS the answer.
        assert!(
            desc.contains("final answer") || desc.contains("final output"),
            "description must say the tool result IS the sub-agent's final answer"
        );
        // No async-era ghosts — these terms describe a model that no
        // longer exists, so a regression that re-introduces them would
        // mislead the model about the dispatch shape.
        assert!(
            !desc.contains("WaitForMail") && !desc.contains("auto-drain"),
            "description must NOT name retired async-era concepts \
             (WaitForMail / auto-drain) \u{2014} #1366 deleted them; background \
             agents came back in Claude Code's shape, with no mailbox."
        );
        assert!(
            desc.contains("run_in_background") && desc.contains("SendMessage"),
            "description must explain background agents and how to reach them"
        );
        // Parallel fan-out via multiple calls in one assistant message
        // is still a thing on the c path — the dispatcher runs them
        // concurrently. The model needs to know that's how it scales out.
        assert!(
            desc.contains("parallel") || desc.contains("concurrent"),
            "description must explain that multiple InvokeAgent calls in \
             one assistant message fan out concurrently \u{2014} the supported \
             scale-out pattern on the sync dispatch model"
        );
        // Fork is still a thing.
        assert!(
            desc.contains("fork"),
            "description must name the fork agent and its context-inheritance role"
        );
    }

    #[test]
    fn test_invoke_agent_description_warns_about_no_nested_invocation() {
        // Sub-agents cannot spawn other sub-agents: fan-out scales
        // delegation, not depth.
        // The model needs to know this so it doesn't try a workaround that
        // hits the empty-tool refusal at runtime.
        let defs = definitions();
        let desc = &defs[0].description;
        assert!(
            desc.contains("CANNOT spawn other sub-agents") || desc.contains("cannot spawn"),
            "description must surface the no-nested-invocation rule"
        );
    }

    #[test]
    fn test_invoke_agent_description_explains_error_marker_convention() {
        // Structural failures (workspace setup, isolation, pre-flight
        // bail) surface either as a `[ERROR: sub-agent ...]` marker
        // (legacy from B18/B21, kept by `execute_sub_agent`) or via
        // the dispatcher's `Err` arm formatted as `Error invoking
        // sub-agent: ...`. The model needs to recognize either form
        // as a structural failure rather than a model answer so it
        // re-strategizes instead of treating the marker as content.
        let defs = definitions();
        let desc = &defs[0].description;
        assert!(
            desc.contains("[ERROR: sub-agent") && desc.contains("Error invoking sub-agent"),
            "description must name BOTH structural-failure markers \
             (`[ERROR: sub-agent` and `Error invoking sub-agent:`) \
             so the model recognizes either form"
        );
    }

    #[test]
    fn test_invoke_agent_description_mentions_result_caching() {
        // SubAgentCache lives on KodaSession and survives across turns.
        // The model should know calls are memoized so it doesn't build its
        // own (worse) memoization on top.
        let defs = definitions();
        let desc = &defs[0].description;
        assert!(
            desc.contains("cache") || desc.contains("memoize"),
            "description must mention result caching so the model doesn't roll its own"
        );
    }

    /// The schema must not carry the old `background` property: running
    /// in the background is `run_in_background`, Claude Code's name (since
    /// 0.7.11). A regression that re-adds `background` (a copy-paste from
    /// the v0.3 schema) would offer the model two ways to say one thing.
    #[test]
    fn test_invoke_agent_schema_does_not_carry_background_param() {
        let defs = definitions();
        let props = defs[0]
            .parameters
            .pointer("/properties")
            .and_then(|v| v.as_object())
            .expect("InvokeAgent schema must declare /properties");
        assert!(
            !props.contains_key("background"),
            "#1366: `background` parameter must stay deleted \u{2014} sub-agents \
             always run synchronously now. Found properties: {:?}",
            props.keys().collect::<Vec<_>>()
        );
        let required = defs[0]
            .parameters
            .pointer("/required")
            .and_then(|v| v.as_array())
            .expect("InvokeAgent schema must declare a `required` array");
        let names: Vec<&str> = required.iter().filter_map(|v| v.as_str()).collect();
        assert!(
            names.contains(&"prompt") && names.contains(&"agent_name"),
            "`prompt` and `agent_name` must remain required (regression guard). \
             Got required = {names:?}"
        );
        assert!(
            !names.contains(&"background"),
            "#1366: `background` must NOT be in the required list. \
             Got required = {names:?}"
        );
    }

    #[test]
    fn test_list_agents_has_builtins() {
        let dir = TempDir::new().unwrap();
        let result = list_agents(dir.path(), None);
        let builtins: Vec<_> = result
            .iter()
            .filter(|(_, _, src)| src == "built-in")
            .collect();
        assert_eq!(builtins.len(), 2, "Expected task/explore built-ins");
        let names: Vec<&str> = result.iter().map(|(n, _, _)| n.as_str()).collect();
        assert!(names.contains(&"task"));
        assert!(names.contains(&"explore"));
        assert!(!names.contains(&"plan"));
        assert!(!names.contains(&"verify"));
        // Default is always excluded from listing
        assert!(!names.contains(&"default"), "Should exclude default agent");
    }

    #[test]
    fn test_list_agents_project_overrides_builtin() {
        let dir = TempDir::new().unwrap();
        let agents_dir = dir.path().join(".koda/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(
            agents_dir.join("reviewer.json"),
            r#"{"name":"reviewer","system_prompt":"You are a custom project reviewer. Your job is to do project-specific reviews."}"#,
        ).unwrap();
        let result = list_agents(dir.path(), None);
        let reviewer = result.iter().find(|(n, _, _)| n == "reviewer");
        assert!(reviewer.is_some());
        assert_eq!(
            reviewer.unwrap().2,
            "project",
            "Project agent should be tagged"
        );
    }

    #[test]
    fn test_discover_all_agents_has_builtins() {
        let dir = TempDir::new().unwrap();
        let agents = discover_all_agents(dir.path(), None);
        let builtins: Vec<_> = agents.iter().filter(|a| a.source == "built-in").collect();
        assert_eq!(builtins.len(), 2, "Expected task/explore built-ins");
        let names: Vec<&str> = builtins.iter().map(|a| a.name.as_str()).collect();
        assert!(names.contains(&"task"));
        assert!(names.contains(&"explore"));
        assert!(!names.contains(&"plan"));
        assert!(!names.contains(&"verify"));
    }

    /// Pin the contract that `task` is THE general-purpose sub-agent.
    ///
    /// Multiple code paths depend on this convention:
    ///
    /// 1. The `InvokeAgent` tool description tells the model
    ///    "Omit agent_name to use the 'task' worker" — dispatch
    ///    code routes a missing `agent_name` to `task`.
    /// 2. The system prompt's `## Available Sub-Agents` section
    ///    surfaces `task` so the model knows generic delegation
    ///    is available.
    /// 3. The `koda`/`default` slot is the **main agent**, not a
    ///    sub-agent — a model delegating to itself would be
    ///    nonsense (and a recursion footgun). They MUST NOT appear
    ///    in discovery output.
    ///
    /// Renaming `task`, removing it, or accidentally letting
    /// `koda`/`default` leak into the sub-agent listing would each
    /// silently break a different production path. This test fails
    /// loudly if any of those four invariants drift.
    #[test]
    fn task_is_general_purpose_subagent_and_main_agent_is_hidden() {
        let dir = TempDir::new().unwrap();
        let agents = discover_all_agents(dir.path(), None);
        let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();

        // (1) `task` exists — the omitted-agent_name dispatch target.
        assert!(
            names.contains(&"task"),
            "`task` must be discoverable — it's the fallback worker for `InvokeAgent {{ prompt: ... }}` calls without an `agent_name`. Discovered: {names:?}"
        );

        // (2) `task`'s description signals general-purpose intent so
        // the model picks it for vague delegation.
        let task = agents.iter().find(|a| a.name == "task").unwrap();
        assert!(
            task.description.to_lowercase().contains("general")
                || task.description.to_lowercase().contains("task worker")
                || task.description.to_lowercase().contains("focused"),
            "`task`'s description must signal general-purpose / fallback worker semantics so the model picks it for vague delegation. Got: {:?}",
            task.description
        );

        // (3) Main-agent slots must never surface as sub-agents.
        assert!(
            !names.contains(&"koda"),
            "`koda` is the main agent identity, NOT a sub-agent — listing it invites self-delegation footguns. Discovered: {names:?}"
        );
        assert!(
            !names.contains(&"default"),
            "`default` is the main-agent config slot, NOT a sub-agent. Discovered: {names:?}"
        );

        // (4) The InvokeAgent tool description still pins `task`
        // as the omitted-agent_name fallback. If someone renames
        // the agent, the docs and the dispatch behavior must be
        // updated together — this catches half-migrations.
        // Accept either single-quoted ('task') or backticked (`task`)
        // form — #1163 switched the description to backticks for
        // consistency, but earlier copies used single quotes.
        let invoke_desc = &definitions()[0].description;
        assert!(
            invoke_desc.contains("'task'") || invoke_desc.contains("`task`"),
            "InvokeAgent description must reference `task` as the omitted-agent_name fallback worker. If you renamed `task`, update the schema and this test together."
        );
    }

    #[test]
    fn test_list_agents_detail_shows_builtins() {
        let dir = TempDir::new().unwrap();
        let result = list_agents_detail(dir.path(), None);
        assert!(result.contains("[built-in]"));
        assert!(result.contains("task"));
        assert!(result.contains("explore"));
    }

    #[test]
    fn test_extract_description_job_pattern() {
        let desc =
            extract_description("You are a reviewer. Your job is to find bugs and improvements.");
        assert_eq!(desc, "Find bugs and improvements");
    }

    #[test]
    fn test_extract_description_role_pattern() {
        let desc = extract_description("You are a paranoid security auditor.");
        assert_eq!(desc, "Paranoid security auditor");
    }

    #[test]
    fn test_extract_description_fallback() {
        let desc = extract_description("Review all the code carefully.");
        assert_eq!(desc, "Review all the code carefully.");
    }

    /// A prompt with no period is cut at a byte limit (80 for the job, 60 for
    /// the role). With one ASCII letter and then three-byte characters, both
    /// limits fall inside a character, so the cut has to move back to the
    /// character's start instead of panicking.
    #[test]
    fn test_extract_description_cuts_on_a_char_boundary() {
        let long = "审".repeat(40);
        for (prefix, kept) in [("Your job is to ", 26), ("You are a ", 19)] {
            let desc = extract_description(&format!("{prefix}x{long}"));
            assert_eq!(desc, format!("X{}", "审".repeat(kept)), "{prefix}");
        }
    }
}
