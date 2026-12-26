//! Pre-confirmation diff previews for destructive tool operations.
//!
//! Computes **structured** preview data before the user confirms an Edit
//! or Write.  The actual rendering (colors, syntax highlighting)
//! is the client's responsibility — koda-core never emits ANSI codes.
//!
//! Edit and Write-overwrite produce a proper unified diff (via `similar`)
//! with context lines and hunk headers — the same information you'd see
//! in `git diff` output.

use crate::tools::{WriteScope, resolve_write_path};
use similar::{ChangeTag, TextDiff};
use std::path::Path;

/// Number of context lines around each change (like `diff -U3`).
const CONTEXT_LINES: usize = 3;

/// Maximum total diff lines before we truncate.
const MAX_DIFF_LINES: usize = 120;

/// How long one diff may take, as the turn's diff allows: past it,
/// `similar` falls back to a coarser diff that is still exact, so a large
/// rewrite can't hold up the edit it previews.
const DIFF_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(100);

/// Maximum lines shown for a new-file preview.
const MAX_WRITE_NEW_LINES: usize = 60;

// ── Data types ────────────────────────────────────────────────

/// Structured diff preview produced by the engine.
///
/// Clients render this however they want (ratatui, HTML, plain text, …).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind")]
pub enum DiffPreview {
    /// Unified diff with context lines and hunk headers.
    /// Used for both Edit and Write-overwrite.
    UnifiedDiff(UnifiedDiffPreview),
    /// New file creation.
    WriteNew(WriteNewPreview),
    /// Target file doesn't exist yet (for Edit on missing file).
    FileNotYetExists,
}

/// A proper unified diff between old and new file content.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct UnifiedDiffPreview {
    /// File path (as given in the tool args).
    pub path: String,
    /// Full old file content (for syntax-context highlighting).
    pub old_content: String,
    /// Full new file content (for syntax-context highlighting).
    pub new_content: String,
    /// Diff hunks with context.
    pub hunks: Vec<DiffHunk>,
    /// Whether hunks were truncated due to size limits.
    pub truncated: bool,
}

/// A single hunk in a unified diff.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct DiffHunk {
    /// 1-based starting line in the old file.
    pub old_start: usize,
    /// Number of lines from the old file in this hunk.
    pub old_count: usize,
    /// 1-based starting line in the new file.
    pub new_start: usize,
    /// Number of lines from the new file in this hunk.
    pub new_count: usize,
    /// The lines in this hunk (context + insertions + deletions).
    pub lines: Vec<DiffLine>,
}

/// A single line within a diff hunk.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct DiffLine {
    /// Whether this line is context, inserted, or deleted.
    pub tag: DiffTag,
    /// The line content (without trailing newline).
    pub content: String,
    /// Line number in the old file (for Context/Delete lines).
    pub old_line: Option<usize>,
    /// Line number in the new file (for Context/Insert lines).
    pub new_line: Option<usize>,
}

/// The type of a diff line.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub enum DiffTag {
    /// Unchanged context line.
    Context,
    /// Line was added.
    Insert,
    /// Line was removed.
    Delete,
}

/// Preview of a Write (new file) operation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct WriteNewPreview {
    /// File path.
    pub path: String,
    /// Total line count of the new file.
    pub line_count: usize,
    /// Total byte count.
    pub byte_count: usize,
    /// First lines (for preview display).
    pub first_lines: Vec<String>,
    /// Whether `first_lines` was truncated.
    pub truncated: bool,
    /// The whole file, for a client that shows it all. Empty in previews
    /// stored before it was added.
    #[serde(default)]
    pub content: String,
}

impl UnifiedDiffPreview {
    /// The whole change as a unified diff: `@@` hunks with three lines of
    /// context and no file header, not cut short as [`Self::hunks`] may be.
    pub fn unified_text(&self) -> String {
        TextDiff::configure()
            .timeout(DIFF_TIMEOUT)
            .diff_lines(&self.old_content, &self.new_content)
            .unified_diff()
            .context_radius(CONTEXT_LINES)
            .to_string()
    }
}

// ── Compute ───────────────────────────────────────────────────

/// Compute a structured diff preview for a tool action.
///
/// Returns `None` for tools that don't need a preview.
pub async fn compute(
    tool_name: &str,
    args: &serde_json::Value,
    project_root: &Path,
) -> Option<DiffPreview> {
    compute_in(tool_name, args, project_root, None).await
}

/// [`compute`] for a session with a notes vault: an edit there is shown
/// as it will be once approved.
pub async fn compute_in(
    tool_name: &str,
    args: &serde_json::Value,
    project_root: &Path,
    notes_vault: Option<&Path>,
) -> Option<DiffPreview> {
    let scope = WriteScope {
        project_root,
        notes_vault,
        vault_approved: true,
    };
    // Asked first, off the turn's thread: working out where a path leads asks
    // the same drive on it, where a stop couldn't end the wait.
    if matches!(tool_name, "Edit" | "Write") {
        let inner = args.get("payload").unwrap_or(args);
        let path = inner.get("path").or(inner.get("file_path"))?.as_str()?;
        crate::tools::file_tools::exists(&project_root.join(path)).await;
    }
    match tool_name {
        "Edit" => preview_edit(args, &scope).await,
        "Write" => preview_write(args, &scope).await,
        _ => None,
    }
}

/// Build a unified diff from old and new content.
///
/// Shared by Edit and Write-overwrite paths.
fn build_unified_diff(path: &str, old_content: &str, new_content: &str) -> UnifiedDiffPreview {
    let diff = TextDiff::configure()
        .timeout(DIFF_TIMEOUT)
        .diff_lines(old_content, new_content);
    let mut hunks = Vec::new();
    let mut total_lines = 0usize;
    let mut truncated = false;

    for group in diff.grouped_ops(CONTEXT_LINES) {
        let mut hunk_lines = Vec::new();
        let mut old_start = 0;
        let mut new_start = 0;
        let mut old_count = 0;
        let mut new_count = 0;
        let mut first = true;

        for op in &group {
            if first {
                old_start = op.old_range().start + 1; // 1-based
                new_start = op.new_range().start + 1;
                first = false;
            }

            for change in diff.iter_changes(op) {
                let content = change.value().trim_end_matches('\n').to_string();
                let (tag, old_line, new_line) = match change.tag() {
                    ChangeTag::Equal => {
                        old_count += 1;
                        new_count += 1;
                        (
                            DiffTag::Context,
                            change.old_index().map(|i| i + 1),
                            change.new_index().map(|i| i + 1),
                        )
                    }
                    ChangeTag::Delete => {
                        old_count += 1;
                        (DiffTag::Delete, change.old_index().map(|i| i + 1), None)
                    }
                    ChangeTag::Insert => {
                        new_count += 1;
                        (DiffTag::Insert, None, change.new_index().map(|i| i + 1))
                    }
                };

                hunk_lines.push(DiffLine {
                    tag,
                    content,
                    old_line,
                    new_line,
                });
            }
        }

        total_lines += hunk_lines.len();
        hunks.push(DiffHunk {
            old_start,
            old_count,
            new_start,
            new_count,
            lines: hunk_lines,
        });

        if total_lines > MAX_DIFF_LINES {
            truncated = true;
            break;
        }
    }

    UnifiedDiffPreview {
        path: path.to_string(),
        old_content: old_content.to_string(),
        new_content: new_content.to_string(),
        hunks,
        truncated,
    }
}

async fn preview_edit(args: &serde_json::Value, scope: &WriteScope<'_>) -> Option<DiffPreview> {
    let inner = args.get("payload").unwrap_or(args);
    let path_str = inner
        .get("path")
        .or(inner.get("file_path"))
        .and_then(|v| v.as_str())?;
    let old_str = inner.get("old_str")?.as_str()?;
    let new_str = inner.get("new_str").and_then(|v| v.as_str()).unwrap_or("");

    let resolved = resolve_write_path(scope, path_str).ok()?;
    if !crate::tools::file_tools::exists(&resolved).await {
        return Some(DiffPreview::FileNotYetExists);
    }
    let old_content = crate::tools::file_tools::read_before_edit(&resolved)
        .await
        .ok()?;
    let replace_all = inner
        .get("replace_all")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // The Edit tool's own replacement, `replace_all` and the fuzzy match
    // included. An edit that will fail changes nothing.
    let new_content =
        crate::tools::file_tools::apply_edit(&old_content, old_str, new_str, replace_all, path_str)
            .map_or_else(|_| old_content.clone(), |(content, _)| content);

    let preview = build_unified_diff(path_str, &old_content, &new_content);
    Some(DiffPreview::UnifiedDiff(preview))
}

async fn preview_write(args: &serde_json::Value, scope: &WriteScope<'_>) -> Option<DiffPreview> {
    let inner = args.get("payload").unwrap_or(args);
    let path_str = inner
        .get("path")
        .or(inner.get("file_path"))
        .and_then(|v| v.as_str())?;
    let content = inner.get("content").and_then(|v| v.as_str())?;
    let resolved = resolve_write_path(scope, path_str).ok()?;

    if crate::tools::file_tools::exists(&resolved).await {
        // Overwrite → produce a real unified diff
        let old_content = crate::tools::file_tools::read_before_edit(&resolved)
            .await
            .ok()?;
        let preview = build_unified_diff(path_str, &old_content, content);
        Some(DiffPreview::UnifiedDiff(preview))
    } else {
        // New file → show content preview
        let content_lines: Vec<&str> = content.lines().collect();
        let line_count = content_lines.len();
        let preview_count = line_count.min(MAX_WRITE_NEW_LINES);
        let first_lines: Vec<String> = content_lines[..preview_count]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let truncated = line_count > MAX_WRITE_NEW_LINES;

        Some(DiffPreview::WriteNew(WriteNewPreview {
            path: path_str.to_string(),
            line_count,
            byte_count: content.len(),
            first_lines,
            truncated,
            content: content.to_string(),
        }))
    }
}

// ── Tests ─────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    /// The preview's new content is what Edit writes, for `replace_all` and
    /// the whitespace-tolerant match as for one exact match.
    #[tokio::test]
    async fn an_edit_preview_matches_what_the_edit_writes() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("a.txt");
        let new_content = |args: serde_json::Value| {
            let root = tmp.path().to_path_buf();
            async move {
                match compute("Edit", &args, &root).await.unwrap() {
                    DiffPreview::UnifiedDiff(diff) => diff.new_content,
                    other => panic!("expected a diff, got {other:?}"),
                }
            }
        };

        std::fs::write(&file, "a\nb\na\n").unwrap();
        let all =
            json!({"file_path": "a.txt", "old_str": "a", "new_str": "z", "replace_all": true});
        assert_eq!(new_content(all).await, "z\nb\nz\n");

        std::fs::write(&file, "keep  \nend\n").unwrap();
        let fuzzy = json!({"file_path": "a.txt", "old_str": "keep\nend", "new_str": "done"});
        assert_eq!(new_content(fuzzy).await, "done\n");

        // An empty `old_str` matches everywhere: Edit refuses it, and the
        // preview doesn't try it.
        let empty =
            json!({"file_path": "a.txt", "old_str": "", "new_str": "zz", "replace_all": true});
        assert_eq!(new_content(empty).await, "keep  \nend\n");

        // Ambiguous without `replace_all`: Edit refuses, so nothing changes.
        std::fs::write(&file, "a\na\n").unwrap();
        let ambiguous = json!({"file_path": "a.txt", "old_str": "a", "new_str": "z"});
        assert_eq!(new_content(ambiguous).await, "a\na\n");
    }

    #[tokio::test]
    async fn test_edit_produces_unified_diff() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("test.rs");
        std::fs::write(&file, "fn main() {\n    println!(\"hello\");\n}\n").unwrap();

        let args = json!({
            "path": file.to_str().unwrap(),
            "old_str": "println!(\"hello\");",
            "new_str": "println!(\"world\");"
        });

        let preview = compute("Edit", &args, tmp.path()).await.unwrap();
        match preview {
            DiffPreview::UnifiedDiff(diff) => {
                assert_eq!(diff.hunks.len(), 1);
                let hunk = &diff.hunks[0];
                // Should have context + delete + insert
                let tags: Vec<_> = hunk.lines.iter().map(|l| l.tag).collect();
                assert!(tags.contains(&DiffTag::Delete));
                assert!(tags.contains(&DiffTag::Insert));
                assert!(tags.contains(&DiffTag::Context));
                // Deleted line should contain "hello"
                let del = hunk
                    .lines
                    .iter()
                    .find(|l| l.tag == DiffTag::Delete)
                    .unwrap();
                assert!(del.content.contains("hello"));
                // Inserted line should contain "world"
                let ins = hunk
                    .lines
                    .iter()
                    .find(|l| l.tag == DiffTag::Insert)
                    .unwrap();
                assert!(ins.content.contains("world"));
            }
            other => panic!("expected UnifiedDiff, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_write_new_file() {
        let tmp = TempDir::new().unwrap();
        let args = json!({
            "path": "new_file.rs",
            "content": "fn main() {}\n"
        });

        let preview = compute("Write", &args, tmp.path()).await.unwrap();
        assert!(matches!(preview, DiffPreview::WriteNew(_)));
    }

    #[tokio::test]
    async fn test_write_overwrite_produces_unified_diff() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("existing.rs");
        std::fs::write(&file, "old content\n").unwrap();

        let args = json!({
            "path": file.to_str().unwrap(),
            "content": "new content\nline 2\n"
        });

        let preview = compute("Write", &args, tmp.path()).await.unwrap();
        match preview {
            DiffPreview::UnifiedDiff(diff) => {
                assert!(!diff.hunks.is_empty());
            }
            other => panic!("expected UnifiedDiff for overwrite, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_unknown_tool_returns_none() {
        let tmp = TempDir::new().unwrap();
        let args = json!({"path": "anything.rs"});
        let preview = compute("Read", &args, tmp.path()).await;
        assert!(preview.is_none());
    }

    #[tokio::test]
    async fn test_edit_missing_file() {
        let tmp = TempDir::new().unwrap();
        let args = json!({
            "path": "nonexistent.rs",
            "old_str": "x", "new_str": "y"
        });
        let preview = compute("Edit", &args, tmp.path()).await.unwrap();
        assert!(matches!(preview, DiffPreview::FileNotYetExists));
    }

    #[tokio::test]
    async fn test_unified_diff_has_line_numbers() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("test.txt");
        std::fs::write(&file, "a\nb\nc\nd\ne\n").unwrap();

        let args = json!({
            "path": file.to_str().unwrap(),
            "old_str": "c", "new_str": "C"
        });

        let preview = compute("Edit", &args, tmp.path()).await.unwrap();
        match preview {
            DiffPreview::UnifiedDiff(diff) => {
                let hunk = &diff.hunks[0];
                // Every line should have at least one line number
                for line in &hunk.lines {
                    assert!(
                        line.old_line.is_some() || line.new_line.is_some(),
                        "line should have a line number: {line:?}"
                    );
                }
            }
            other => panic!("expected UnifiedDiff, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_write_new_file_truncates_long_content() {
        let tmp = TempDir::new().unwrap();
        // Create content with more lines than MAX_WRITE_NEW_LINES (60)
        let content: String = (1..=100).map(|i| format!("line {i}\n")).collect();
        let args = json!({ "path": "big_new_file.rs", "content": content });

        let preview = compute("Write", &args, tmp.path()).await.unwrap();
        match preview {
            DiffPreview::WriteNew(w) => {
                assert_eq!(w.line_count, 100);
                assert_eq!(w.first_lines.len(), 60);
                assert!(w.truncated);
            }
            other => panic!("expected WriteNew, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_build_unified_diff_truncates_large_diffs() {
        // Produce a diff with more than MAX_DIFF_LINES (120) changed lines
        let old: String = (1..=200).map(|i| format!("old line {i}\n")).collect();
        let new: String = (1..=200).map(|i| format!("new line {i}\n")).collect();

        let diff = build_unified_diff("test.txt", &old, &new);
        assert!(diff.truncated, "large diff should be truncated");
    }
}
