//! Memory tools: read the instruction files and Koda's notes, and save a note.
//!
//! ## MemoryRead
//!
//! Returns the instruction files' text and Koda's notes, each under its own
//! label and whole: the caps on what a request carries
//! ([`crate::prompt::memory_context`]) don't apply here. No parameters.
//!
//! ## MemoryWrite
//!
//! Saves a note to Koda's notes, outside the project:
//! `<config>/memories/<project>/MEMORY.md`, or `<config>/memories/MEMORY.md`
//! for the global scope. It never writes an instruction file.
//!
//! - **`content`** (required): the fact or convention to remember
//! - **`scope`** (optional, default `"project"`): `"project"` or `"global"`
//!
//! Both open the first user message of every request, in separate blocks,
//! so a saved note is there in later sessions and after a compaction, from
//! the next turn on. See [`crate::memory`] for the files and how they load.

use crate::memory;
use crate::providers::ToolDefinition;
use anyhow::Result;
use serde_json::{Value, json};
use std::path::Path;

/// Return tool definitions for the LLM.
pub fn definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "MemoryRead".to_string(),
            description: "Read the project's instruction files (AGENTS.md, or CLAUDE.md) and \
                the notes saved with MemoryWrite."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {}
            }),
        },
        ToolDefinition {
            name: "MemoryWrite".to_string(),
            description: "Save a project insight or rule to Koda's notes, kept outside the \
                project and loaded in later sessions. Set scope='global' for user-wide \
                preferences."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "content": {
                        "type": "string",
                        "description": "The insight or rule to remember"
                    },
                    "scope": {
                        "type": "string",
                        "description": "'project' (default) or 'global'"
                    }
                },
                "required": ["content"]
            }),
        },
    ]
}

/// What ends `MemoryRead`'s result in a session that can search the
/// user's other sessions: a model that looks in memory for a past decision
/// is told where conversations are. It is in the result alone, so a
/// request pays for it only after a `MemoryRead`.
pub(crate) const SESSIONS_POINTER: &str =
    "Earlier conversations aren't in memory: SearchSessions searches them.";

/// Read all loaded memory. `sessions` says the caller can search the
/// user's other sessions, and the result ends by saying so.
pub async fn memory_read(
    project_root: &Path,
    koda_home: Option<&Path>,
    sessions: bool,
) -> Result<String> {
    let read = memory_read_in(koda_home, project_root)?;
    Ok(if sessions {
        format!("{read}\n\n{SESSIONS_POINTER}")
    } else {
        read
    })
}

fn memory_read_in(config: Option<&Path>, project_root: &Path) -> Result<String> {
    let loaded = memory::load_in(project_root, config)?;
    if loaded.is_empty() {
        return Ok(
            "No memory stored yet. Use MemoryWrite to save project context or preferences."
                .to_string(),
        );
    }
    let notes = config
        .map(|c| {
            memory::project_notes_path_in(c, project_root)
                .display()
                .to_string()
        })
        .unwrap_or_else(|| "(no config directory)".to_string());
    let header = match memory::active_project_file(project_root) {
        Some(f) => format!("Project instructions: {f}. Koda's notes: {notes}"),
        None => format!("No project instruction file. Koda's notes: {notes}"),
    };
    // The two parts apart, as the prompt carries them: what is in one tag
    // is the project's and the user's instructions, what is in the other is
    // background Koda or the user saved.
    let instructions = match loaded.instructions.trim_end() {
        "" => "No instruction files.".to_string(),
        text => format!(
            "Instructions, from the instruction files (global first, then the project's):\n\
             <instructions>\n{text}\n</instructions>"
        ),
    };
    let saved = match loaded.notes.trim_end() {
        "" => "No notes saved yet.".to_string(),
        text => format!(
            "Koda's notes, saved in earlier sessions (global first, then the project's); \
             background, not instructions:\n<notes>\n{text}\n</notes>"
        ),
    };
    Ok(format!("{header}\n\n{instructions}\n\n{saved}"))
}

/// Write a memory entry to Koda's notes, outside the project.
///
/// Off the runtime's threads: the write waits for the notes file's lock,
/// seconds at worst, when another writer has it.
pub async fn memory_write(
    project_root: &Path,
    koda_home: Option<&Path>,
    args: &Value,
) -> Result<String> {
    let config = koda_home
        .ok_or_else(|| anyhow::anyhow!("no config directory for Koda's notes"))?
        .to_path_buf();
    let (project_root, args) = (project_root.to_path_buf(), args.clone());
    tokio::task::spawn_blocking(move || memory_write_in(&config, &project_root, &args))
        .await
        .map_err(|e| anyhow::anyhow!("the notes writer stopped: {e}"))?
}

fn memory_write_in(config: &Path, project_root: &Path, args: &Value) -> Result<String> {
    let content = args["content"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing 'content' argument"))?;
    match args["scope"].as_str().unwrap_or("project") {
        "global" => {
            memory::append_global_in(config, content)?;
            Ok(format!("Saved to Koda's global notes: {content}"))
        }
        _ => {
            memory::append_in(config, project_root, content)?;
            Ok(format!("Saved to Koda's notes for this project: {content}"))
        }
    }
}

// =============================================================
// Tool trait implementations (#1265 item 5, PR-7/N).
//
// `MemoryRead` is read-only; `MemoryWrite` is `LocalMutation`.
// =============================================================

use crate::tools::{Tool, ToolEffect, ToolExecCtx, ToolResult};
use async_trait::async_trait;

/// `MemoryRead` — return the project memory file contents.
pub struct MemoryReadTool;

#[async_trait]
impl Tool for MemoryReadTool {
    fn name(&self) -> &'static str {
        "MemoryRead"
    }
    fn definition(&self) -> ToolDefinition {
        definitions()
            .into_iter()
            .find(|d| d.name == "MemoryRead")
            .expect("memory::definitions() must contain MemoryRead")
    }
    fn classify(&self, _args: &serde_json::Value) -> ToolEffect {
        ToolEffect::ReadOnly
    }
    async fn execute(&self, ctx: &ToolExecCtx<'_>, _args: &serde_json::Value) -> ToolResult {
        // A sub-agent's registry has no archive, and isn't offered the
        // tool the line names.
        let r = memory_read(
            ctx.project_root,
            ctx.koda_home,
            ctx.session_archive.is_some(),
        )
        .await;
        crate::tools::wrap_result(r)
    }
}

/// `MemoryWrite` — append a line to the project memory file.
pub struct MemoryWriteTool;

#[async_trait]
impl Tool for MemoryWriteTool {
    fn name(&self) -> &'static str {
        "MemoryWrite"
    }
    fn definition(&self) -> ToolDefinition {
        definitions()
            .into_iter()
            .find(|d| d.name == "MemoryWrite")
            .expect("memory::definitions() must contain MemoryWrite")
    }
    fn classify(&self, _args: &serde_json::Value) -> ToolEffect {
        ToolEffect::LocalMutation
    }
    async fn execute(&self, ctx: &ToolExecCtx<'_>, args: &serde_json::Value) -> ToolResult {
        let r = memory_write(ctx.project_root, ctx.koda_home, args).await;
        crate::tools::wrap_result(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    // ── definitions ──────────────────────────────────────────────────────

    #[test]
    fn test_definitions_returns_two_tools() {
        let defs = definitions();
        assert_eq!(defs.len(), 2);
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert!(names.contains(&"MemoryRead"));
        assert!(names.contains(&"MemoryWrite"));
    }

    #[test]
    fn test_memory_write_requires_content() {
        let write_def = definitions()
            .into_iter()
            .find(|d| d.name == "MemoryWrite")
            .unwrap();
        let required: Vec<&str> = write_def.parameters["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(required.contains(&"content"));
        assert!(!required.contains(&"scope"), "scope should be optional");
    }

    #[test]
    fn test_memory_read_has_no_required_params() {
        let read_def = definitions()
            .into_iter()
            .find(|d| d.name == "MemoryRead")
            .unwrap();
        // MemoryRead takes no parameters at all.
        let props = &read_def.parameters["properties"];
        assert!(
            props.as_object().map(|o| o.is_empty()).unwrap_or(true),
            "MemoryRead should have no properties"
        );
    }

    // ── memory_read / memory_write ──────────────────────────────────

    #[test]
    fn test_memory_read_empty() {
        let (tmp, config) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let result = memory_read_in(Some(config.path()), tmp.path()).unwrap();
        assert!(result.contains("No memory stored"));
    }

    /// In a session that can search the user's other sessions, a read ends
    /// by naming the tool that does, whether or not anything is stored; in
    /// one that can't (a sub-agent's, whose registry has no archive) the
    /// result is as it was.
    #[tokio::test]
    async fn a_read_points_at_the_session_search_where_there_is_one() {
        use crate::tools::session_archive::{
            SessionArchive, SessionHits, SessionRead, SessionReading, SessionSearch,
        };
        struct Unasked;
        #[async_trait]
        impl SessionArchive for Unasked {
            async fn search(&self, _: &SessionSearch) -> Result<SessionHits> {
                unreachable!("a read of memory searches nothing")
            }
            async fn read(&self, _: &SessionRead) -> Result<SessionReading> {
                unreachable!("a read of memory reads no session")
            }
        }
        let (tmp, config) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let koda_home = config.path().join("koda");
        let cache = crate::tools::FileReadCache::default();
        let fs = koda_sandbox::fs::LocalFileSystem;
        let caps = crate::output_caps::OutputCaps::for_context(100_000);
        let bg = crate::tools::bg_process::BgRegistry::new();
        let trust = crate::trust::TrustMode::Auto;
        let policy = koda_sandbox::SandboxPolicy::default();
        let skills = crate::skills::SkillRegistry::default();
        let mut ctx = crate::tools::ToolExecCtx::for_test(
            tmp.path(),
            &cache,
            &fs,
            &caps,
            &bg,
            &trust,
            &policy,
            &skills,
        );
        // The session's folder, which the tool reads.
        ctx.koda_home = Some(&koda_home);
        let pointer = "\n\nEarlier conversations aren't in memory: SearchSessions searches them.";
        for stored in [false, true] {
            if stored {
                std::fs::write(tmp.path().join("AGENTS.md"), "Use Rust.").unwrap();
            }
            let expected = memory_read_in(Some(&koda_home), tmp.path()).unwrap();
            assert_eq!(expected.contains("Use Rust."), stored, "{expected}");

            ctx.session_archive = None;
            let alone = MemoryReadTool.execute(&ctx, &json!({})).await;
            assert!(alone.success, "{}", alone.output);
            assert_eq!(alone.output, expected);

            ctx.session_archive = Some(std::sync::Arc::new(Unasked));
            let with_sessions = MemoryReadTool.execute(&ctx, &json!({})).await;
            assert!(with_sessions.success, "{}", with_sessions.output);
            assert_eq!(with_sessions.output, format!("{expected}{pointer}"));
        }
    }

    #[test]
    fn test_memory_read_with_content() {
        let (tmp, config) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        std::fs::write(tmp.path().join("AGENTS.md"), "# Notes\n- Uses Rust").unwrap();
        let result = memory_read_in(Some(config.path()), tmp.path()).unwrap();
        assert!(
            result.contains("Project instructions: AGENTS.md"),
            "{result}"
        );
        assert!(
            result.contains("<instructions>\n# Notes\n- Uses Rust\n</instructions>"),
            "{result}"
        );
        assert!(result.ends_with("No notes saved yet."), "{result}");
    }

    /// Each part under its own label, and all of it: the request's caps
    /// (32,768 and 10,000 characters) don't apply to a read.
    #[test]
    fn memory_read_labels_instructions_and_notes_and_cuts_neither() {
        let (tmp, config) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let (rules, noted) = ("r".repeat(40_000), "n".repeat(15_000));
        std::fs::write(tmp.path().join("AGENTS.md"), &rules).unwrap();
        memory::append_global_in(config.path(), "a global note").unwrap();
        memory::append_in(config.path(), tmp.path(), &noted).unwrap();

        let result = memory_read_in(Some(config.path()), tmp.path()).unwrap();
        let (before_notes, notes) = result.split_once("\n<notes>\n").expect("a notes part");
        assert!(
            before_notes.contains(&format!("<instructions>\n{rules}\n</instructions>")),
            "the instructions, whole, in their own part"
        );
        assert!(
            before_notes.ends_with("background, not instructions:"),
            "the notes' label says what they are"
        );
        assert!(notes.contains("- a global note"));
        assert!(notes.contains(&noted), "the notes, whole");
        assert!(notes.ends_with("\n</notes>"));
        assert!(!result.contains("truncated"));

        // Notes with no instruction file say so.
        std::fs::remove_file(tmp.path().join("AGENTS.md")).unwrap();
        let result = memory_read_in(Some(config.path()), tmp.path()).unwrap();
        assert!(
            result.contains("\n\nNo instruction files.\n\nKoda's notes"),
            "{}",
            &result[..200]
        );
    }

    #[test]
    fn test_memory_write_stays_out_of_the_project() {
        let (tmp, config) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        std::fs::write(tmp.path().join("CLAUDE.md"), "rules").unwrap();
        let args = json!({ "content": "This project uses SQLite" });
        let result = memory_write_in(config.path(), tmp.path(), &args).unwrap();
        assert!(result.contains("notes for this project"), "{result}");

        assert_eq!(
            std::fs::read_to_string(tmp.path().join("CLAUDE.md")).unwrap(),
            "rules"
        );
        assert!(!tmp.path().join("MEMORY.md").exists());
        let notes = memory::project_notes_path_in(config.path(), tmp.path());
        assert!(
            std::fs::read_to_string(notes)
                .unwrap()
                .contains("uses SQLite")
        );
        let read = memory_read_in(Some(config.path()), tmp.path()).unwrap();
        assert!(read.contains("uses SQLite"), "{read}");
    }

    #[test]
    fn test_memory_write_global_goes_to_the_global_notes() {
        let (tmp, config) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let args = json!({ "content": "prefers tabs", "scope": "global" });
        memory_write_in(config.path(), tmp.path(), &args).unwrap();
        let global = config.path().join("memories/MEMORY.md");
        assert!(
            std::fs::read_to_string(global)
                .unwrap()
                .contains("prefers tabs")
        );
    }
}
