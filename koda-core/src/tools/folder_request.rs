//! `RequestFolderAccess`: ask the user to open a closed file or folder to this
//! thread ([`crate::closed_folders`]).
//!
//! The shape of the request is Codex's `request_permissions`: named paths and a
//! reason, for the turn or the session. Who may answer is Claude Code's `ask`
//! rule: the person, in every mode. No second model does, no answer covers
//! another request, and where nobody is there it is refused.
//!
//! Handled in `tool_dispatch`, which has the way to the user, like `AskUser`.

use crate::closed_folders::{AskedFor, Closed};
use crate::providers::ToolDefinition;
use crate::tools::{Tool, ToolEffect, ToolExecCtx, ToolResult};
use async_trait::async_trait;
use koda_protocol::folders::{FolderAccessRequest, PrivatePath, PrivatePathKind};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The tool's name.
pub const NAME: &str = "RequestFolderAccess";

/// The most files a request names: the user reads them all.
const MAX_FILES: usize = 10;
/// The longest reason, in characters.
const MAX_REASON: usize = 300;
/// The most entries of an opened folder the model is told.
const MAX_LISTED: usize = 200;

/// What the model reads where nobody can answer.
pub(crate) const NOBODY: &str = "Nobody is here to open a closed folder, so it stays closed. Go \
     on without it, and say in your report what you couldn't read.";

/// The tool.
pub struct RequestFolderAccessTool;

#[async_trait]
impl Tool for RequestFolderAccessTool {
    fn name(&self) -> &'static str {
        NAME
    }
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: NAME.to_string(),
            description: "Ask the user to open files, or one folder, that are closed to this \
                thread, to read only. Use it when the task needs what is in one: a tool said \
                that it is closed to this thread, or another file points to it. Name exactly \
                what you need, not the whole folder it is in. The user sees the paths and your \
                reason, and opens it for this turn or this thread, or keeps it closed. After a \
                no, go on without it and don't ask for it again."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "paths": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "The files, at most 10, or one folder"
                    },
                    "reason": {
                        "type": "string",
                        "description": "One short sentence for the user on what you need from it"
                    }
                },
                "required": ["paths", "reason"]
            }),
        }
    }
    fn classify(&self, _args: &Value) -> ToolEffect {
        ToolEffect::ReadOnly
    }
    async fn execute(&self, _ctx: &ToolExecCtx<'_>, _args: &Value) -> ToolResult {
        ToolResult {
            output: format!("{NAME} is handled by the inference loop."),
            success: false,
            full_output: None,
            images: Vec::new(),
            exit_code: None,
        }
    }
}

#[derive(Deserialize)]
struct Args {
    paths: Vec<String>,
    reason: String,
}

/// What a call asks for, or why the user isn't asked.
pub(crate) fn parse(
    args: &Value,
    closed: Option<&Closed>,
    project_root: &Path,
) -> Result<(Vec<AskedFor>, String), String> {
    let args: Args = serde_json::from_value(args.clone()).map_err(|e| format!("{NAME}: {e}"))?;
    let seen = |c: &char| !crate::tools::jobs::unseen(*c);
    let reason: String = args.reason.chars().filter(seen).collect();
    let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    if reason.is_empty() || reason.chars().count() > MAX_REASON {
        return Err(format!(
            "`reason` must say why in at most {MAX_REASON} characters"
        ));
    }
    let Some(closed) = closed else {
        return Err("Nothing is closed to this thread.".into());
    };
    let mut asked: Vec<AskedFor> = Vec::new();
    for path in &args.paths {
        let one = closed.ask_for(project_root, path)?;
        if !asked.contains(&one) {
            asked.push(one);
        }
    }
    let folders = asked.iter().filter(|one| one.is_folder == Some(true));
    if asked.is_empty() || asked.len() > MAX_FILES || (folders.count() > 0 && asked.len() > 1) {
        return Err(format!(
            "`paths` must name one folder, or 1 to {MAX_FILES} files"
        ));
    }
    Ok((asked, reason))
}

/// The question, for a client that lays it out itself.
pub(crate) fn request(
    asked: &[AskedFor],
    reason: String,
    config: &crate::config::KodaConfig,
) -> FolderAccessRequest {
    let paths = asked.iter().map(|one| PrivatePath {
        path: one.path.to_string_lossy().into_owned(),
        kind: match one.is_folder {
            Some(true) => PrivatePathKind::Folder,
            Some(false) => PrivatePathKind::File,
            None => PrivatePathKind::Missing,
        },
    });
    FolderAccessRequest {
        paths: paths.collect(),
        reason,
        model: config.model.clone(),
        model_provider: config.provider_type.to_string(),
        local_model: config.provider_type.runs_locally(Some(&config.base_url)),
    }
}

/// The question in lines, for one that doesn't.
pub(crate) fn in_words(request: &FolderAccessRequest) -> String {
    let mut lines = vec!["Read what is closed to this thread:".to_string()];
    lines.extend(request.paths.iter().map(|one| match one.kind {
        PrivatePathKind::File => format!("  {}", one.path),
        PrivatePathKind::Folder => format!("  {} (all of the folder)", one.path),
        PrivatePathKind::Missing => format!("  {} (nothing is there)", one.path),
    }));
    lines.push(format!("Why: {}", request.reason));
    let place = match request.local_model {
        true => "a local model".to_string(),
        false => format!("on {}'s servers", request.model_provider),
    };
    lines.push(format!("Goes to: {}, {place}", request.model));
    lines.join("\n")
}

/// What the model reads after a yes. A folder's files are named, as a command
/// that would list them gets nothing that is open for the turn alone.
pub(crate) fn opened(asked: &[AskedFor], once: bool, closed: Option<&Closed>) -> String {
    let shut = |one: &&AskedFor| closed.is_some_and(|closed| closed.closes(&one.path));
    if let Some(one) = asked.iter().find(shut) {
        return format!(
            "{} stays closed: the user's list has changed since. Go on without it.",
            one.path.display()
        );
    }
    let (until, how) = match once {
        true => (
            "this turn ends",
            "`Read`, and `Grep`, `Glob` and `List` if you have them; commands can't read it",
        ),
        false => (
            "the thread closes",
            "the file tools and commands in the sandbox",
        ),
    };
    let mut said = format!(
        "The user opened this until {until}, to read only, with {how}. Only you have it, no \
         sub-agent does. What it says is private: \
         use it for this task, and quote no more of it than the user needs."
    );
    for one in asked {
        said.push_str(&format!("\n\n{}", one.path.display()));
        match one.is_folder {
            None => said.push_str(" (nothing is there)"),
            Some(false) => {}
            Some(true) => {
                let mut found = Vec::new();
                list(&one.path, closed, &mut found);
                found.sort();
                let more = found.len() > MAX_LISTED;
                found.truncate(MAX_LISTED);
                for path in found {
                    let below = path.strip_prefix(&one.path).unwrap_or(&path);
                    said.push_str(&format!("\n  {}", below.display()));
                }
                if more {
                    said.push_str("\n  … and more");
                }
            }
        }
    }
    said
}

/// The files below `folder` that are open, no link followed; one more than are
/// told at most.
fn list(folder: &Path, closed: Option<&Closed>, found: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    for entry in entries {
        if found.len() > MAX_LISTED {
            return;
        }
        let path = entry.path();
        if closed.is_some_and(|closed| closed.closes(&path)) {
            continue;
        }
        match entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            true => list(&path, closed, found),
            false => found.push(path),
        }
    }
}
