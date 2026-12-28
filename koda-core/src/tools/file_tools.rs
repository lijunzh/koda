//! File system tools: Read, Write, Edit and List. Deleting goes through Bash,
//! as in Codex and Claude Code.
//!
//! **Path policy** (see `docs/src/sandbox.md` for full rationale):
//! - Read / List use `resolve_path_unrestricted` — any path on the filesystem.
//! - Write / Edit use `safe_resolve_path` — the project root, the temporary
//!   folders and, once approved, the notes vault.
//!
//! ## Tools
//!
//! | Tool | Description | Effect |
//! |---|---|---|
//! | **Read** | Read file contents with line numbers. Supports `start_line`/`num_lines` for large files. | ReadOnly |
//! | **Write** | Create a new file or overwrite an existing one. Use `overwrite: true` to replace. | LocalMutation |
//! | **Edit** | Find-and-replace in an existing file. Matches `old_str` exactly and replaces with `new_str`. Use `replace_all: true` to replace all occurrences. | LocalMutation |
//! | **List** | List files and directories. Respects `.gitignore`. | ReadOnly |
//!
//! ## Path safety
//!
//! All file paths resolve relative to the project root for relative inputs, or
//! as-is for absolute inputs.  Read / List accept any reachable path;
//! Write / Edit only the folders above, and write through the `fs` they are
//! given, which the registry routes into the kernel sandbox
//! (`super::write_sandbox`).

use sha2::{Digest, Sha256};

use super::resolve_read_path;
use super::{WriteScope, resolve_write_path, write_roots};
use crate::providers::ToolDefinition;
use anyhow::Result;
use koda_sandbox::fs::FileSystem;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Return tool definitions for the LLM.
pub fn definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "Read".to_string(),
            description: "Read the contents of a file. Each line comes back as its line \
                number, a tab, then the text, like `cat -n`. A file too long for one result \
                stops at a whole line and says which start_line continues it. \
                For large files (>500 lines), use start_line and num_lines to read specific \
                portions instead of the whole file. A Jupyter notebook (.ipynb) comes back \
                as its cells with their outputs; give start_line or num_lines to read its \
                JSON instead, as Edit matches it. A PDF of up to 10 pages comes back whole; \
                read a longer one in ranges with pages, such as \"1-5\", at most 20 pages \
                at a time. ALWAYS read a file before editing it — \
                never guess at file contents."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "file_path": {
                        "type": "string",
                        "description": "Relative or absolute path to the file"
                    },
                    "start_line": {
                        "type": "integer",
                        "description": "1-based line to start from (default: 1)"
                    },
                    "num_lines": {
                        "type": "integer",
                        "description": "How many lines to read (default: to the end of the file)"
                    },
                    "pages": {
                        "type": "string",
                        "description": "For a PDF: the page or range to read, such as \"3\" or \"1-5\" (at most 20 pages)"
                    }
                },
                "required": ["file_path"]
            }),
        },
        ToolDefinition {
            name: "Write".to_string(),
            description: "Create a new file or overwrite an existing one. \
                Set overwrite=true to replace an existing file, which needs a Read \
                of it first. For targeted edits to existing files, prefer Edit instead."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "file_path": {
                        "type": "string",
                        "description": "Relative or absolute path to the file"
                    },
                    "content": {
                        "type": "string",
                        "description": "The full content to write"
                    },
                    "overwrite": {
                        "type": "boolean",
                        "description": "Must be true to overwrite an existing file (default: false)"
                    }
                },
                "required": ["file_path", "content"]
            }),
        },
        ToolDefinition {
            name: "Edit".to_string(),
            description: "Targeted find-and-replace in an existing file. \
                Matches exact 'old_str' and replaces it with 'new_str'. \
                Read the file first, whole or the lines you change: Edit refuses a \
                file you haven't read, and search results don't count. \
                Keep each diff small — target only the minimal snippet you want changed. \
                Make one Edit call per change; calls to one file run in order. \
                Never paste an entire file inside old_str."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "file_path": {
                        "type": "string",
                        "description": "Path to the file to edit"
                    },
                    "old_str": {
                        "type": "string",
                        "description": "Exact text to find in the file: the text after the line number and tab that Read shows, never the number itself"
                    },
                    "new_str": {
                        "type": "string",
                        "description": "Text to replace it with"
                    },
                    "replace_all": {
                        "type": "boolean",
                        "description": "Replace all occurrences instead of just the first (default: false)"
                    }
                },
                "required": ["file_path", "old_str", "new_str"]
            }),
        },
        ToolDefinition {
            name: "List".to_string(),
            description: "List files and directories in a given path. Respects .gitignore \
                and skips common noise (node_modules, __pycache__, .git). \
                Use with recursive=false (default) to explore project structure one level \
                at a time. Use with recursive=true for a full tree view. \
                For finding files by pattern (e.g. all *.rs files), prefer Glob instead."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "file_path": {
                        "type": "string",
                        "description": "Directory to list (default: project root)"
                    },
                    "recursive": {
                        "type": "boolean",
                        "description": "Whether to recurse into subdirectories (default: false)"
                    }
                }
            }),
        },
    ]
}

/// Read file contents, with optional line-range selection.
/// When a line range is requested, only reads lines up to the end of the range
/// instead of loading the entire file into memory.
///
/// A full read stops at `max_bytes`, so the model sees how to read the rest
/// rather than the generic cut applied to every tool result in history.
pub async fn read_file(
    project_root: &Path,
    args: &Value,
    cache: &super::FileReadCache,
    fs: &dyn FileSystem,
    max_bytes: usize,
) -> Result<String> {
    match read_text_or_image(project_root, args, cache, fs, max_bytes).await? {
        ReadOutput::Text(text) => Ok(text),
        ReadOutput::Notebook { path, notebook } => {
            Ok(rendered_notebook(&path, &notebook, false, max_bytes)?.text)
        }
        ReadOutput::Pdf { path, .. } => anyhow::bail!(
            "{path} is a PDF, which only the Read tool shows: give it the path, and pages \
             for a long one. Or inspect it with Bash, such as `pdftotext {path} -`."
        ),
        ReadOutput::Image { path, .. } => anyhow::bail!(
            "{path} is an image, which Read can't show here. Inspect it with Bash \
             instead, such as `file {path}`, or a tool that reads its format."
        ),
    }
}

/// What a read gives: a file's text, or an image file's bytes.
#[derive(Debug)]
pub enum ReadOutput {
    /// The numbered lines, as Read returns them.
    Text(String),
    /// A PDF, as read.
    Pdf {
        /// The path as asked for.
        path: String,
        /// The file's bytes.
        bytes: Vec<u8>,
    },
    /// A Jupyter notebook read whole, to be shown as its cells.
    Notebook {
        /// The path as asked for.
        path: String,
        /// The parsed notebook.
        notebook: Value,
    },
    /// An image file (PNG, JPEG, GIF, WebP), as read.
    Image {
        /// The path as asked for.
        path: String,
        /// Its media type, by its signature.
        media_type: &'static str,
        /// The file's bytes.
        bytes: Vec<u8>,
    },
}

/// [`read_file`], with an image file given back as its bytes rather than
/// refused, for a model that takes images (Read v2).
pub async fn read_text_or_image(
    project_root: &Path,
    args: &Value,
    cache: &super::FileReadCache,
    fs: &dyn FileSystem,
    max_bytes: usize,
) -> Result<ReadOutput> {
    let path_str =
        super::path_arg(args).ok_or_else(|| anyhow::anyhow!("Missing 'file_path' argument"))?;
    let resolved = resolve_read_path(project_root, path_str)?;

    // No symlink traversal check — reads are unrestricted (docs/src/sandbox.md).

    let start_line = args["start_line"].as_u64();
    let num_lines = args["num_lines"].as_u64();

    // Use tokio::fs::metadata for the mtime/size cache check — this is a
    // host-side performance optimization only; actual content reads go through
    // the FileSystem abstraction.
    let metadata = tokio::fs::metadata(&resolved)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to read {}: {}", resolved.display(), e))?;

    let mtime = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    let size = metadata.len();
    // An image too large to send is refused before it is read, as Claude
    // Code's Read refuses one over 128 MB.
    if size > super::notebook::MAX_NOTEBOOK_FILE_BYTES
        && path_str.to_ascii_lowercase().ends_with(".ipynb")
    {
        anyhow::bail!(
            "{path_str} is too large to read as a notebook ({} MB). Read part of it with \
             Bash, such as `jq '.cells[0:20]' {path_str}`.",
            size / (1024 * 1024)
        );
    }
    if size > super::media::MAX_IMAGE_FILE_BYTES && has_image_extension(path_str) {
        anyhow::bail!(
            "{path_str} is too large to read as an image ({} MB). Resize it or \
             export a smaller copy, such as with ImageMagick via Bash, then read that.",
            size / (1024 * 1024)
        );
    }

    let cache_key = format!("{}:{:?}:{:?}", resolved.display(), start_line, num_lines);

    // For full-file reads we compute a SHA-256 content hash to enable
    // staleness detection in edit_file (Gemini CLI strategy).
    let mut content_sha256 = String::new();

    // Read the full file through the FileSystem abstraction (no cap — we truncate
    // for display below, but hash the raw content for staleness detection).
    let raw_bytes = fs
        .read(&resolved, None)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to read {}: {}", resolved.display(), e))?;
    if let Some(media_type) = image_media_type(&raw_bytes) {
        return Ok(ReadOutput::Image {
            path: path_str.to_string(),
            media_type,
            bytes: raw_bytes,
        });
    }
    if raw_bytes.starts_with(b"%PDF-") {
        return Ok(ReadOutput::Pdf {
            path: path_str.to_string(),
            bytes: raw_bytes,
        });
    }
    // Decoded as text, a binary file is noise that costs tokens; Claude
    // Code's Read refuses one too.
    if let Some(kind) = binary_kind(&raw_bytes) {
        anyhow::bail!(
            "{path_str} is {kind}, which Read can't show. Inspect it with Bash \
             instead, such as `file {path_str}`, or a tool that reads its format."
        );
    }
    let raw_content = String::from_utf8_lossy(&raw_bytes).into_owned();

    // A notebook read whole comes back as its cells (Claude Code's Read);
    // with a line range, as its JSON's numbered lines, which Edit matches.
    if start_line.is_none()
        && num_lines.is_none()
        && let Some(notebook) = super::notebook::parse(path_str, &raw_bytes)
    {
        let hash = format!("{:x}", Sha256::digest(&raw_bytes));
        let mut cache_guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        cache_guard.insert(cache_key, (size, mtime, hash));
        return Ok(ReadOutput::Notebook {
            path: path_str.to_string(),
            notebook,
        });
    }

    let output = numbered_window(&raw_content, start_line, num_lines, max_bytes);
    if start_line.is_none() && num_lines.is_none() {
        // Hash the whole file, even when the window stops short, so
        // edit_file can tell if it changes between this read and a write.
        content_sha256 = format!("{:x}", Sha256::digest(&raw_bytes));
    }

    // Update the cache after a successful read
    {
        let mut cache_guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        cache_guard.insert(cache_key, (size, mtime, content_sha256));
    }

    Ok(ReadOutput::Text(output))
}

/// What a file is when it isn't text: by its signature (an image, a PDF, an
/// archive), or a NUL byte in its first 8 KiB, git's test for a binary file.
/// Text in another encoding has no NUL bytes, so it is still read.
pub fn binary_kind(bytes: &[u8]) -> Option<&'static str> {
    if image_media_type(bytes).is_some() {
        return Some("an image");
    }
    const SIGNATURES: [(&[u8], &str); 5] = [
        (b"%PDF-", "a PDF"),
        (
            b"PK\x03\x04",
            "an archive (zip, or a format built on it such as .docx or .xlsx)",
        ),
        (b"\x1f\x8b", "a gzip archive"),
        (b"\x7fELF", "a program"),
        (b"\xcf\xfa\xed\xfe", "a program"),
    ];
    if let Some((_, kind)) = SIGNATURES
        .iter()
        .find(|(magic, _)| bytes.starts_with(magic))
    {
        return Some(kind);
    }
    bytes[..bytes.len().min(8192)]
        .contains(&0)
        .then_some("a binary file")
}

/// Whether `path` names an image by its extension.
fn has_image_extension(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

/// An image's media type, by its signature: the formats every provider
/// Koda supports takes (PNG, JPEG, GIF, WebP).
pub fn image_media_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Lines `start_line..` of `content` (1-based, from the first line when
/// omitted), at most `num_lines` of them (to the end when omitted), each shown
/// as its line number, a tab and the text, like `cat -n`. Stops at a whole line
/// before `max_bytes` and says which line continues it; a single line longer
/// than that is cut at a character boundary.
fn numbered_window(
    content: &str,
    start_line: Option<u64>,
    num_lines: Option<u64>,
    max_bytes: usize,
) -> String {
    let total = content.lines().count();
    if total == 0 {
        return "(empty file)".to_string();
    }
    let start = usize::try_from(start_line.unwrap_or(1))
        .unwrap_or(usize::MAX)
        .max(1);
    if start > total {
        return format!("The file has {total} lines; start_line {start} is past the end.");
    }
    let want = num_lines.map_or(usize::MAX, |n| usize::try_from(n).unwrap_or(usize::MAX));
    let mut out = String::new();
    for (i, line) in content.lines().enumerate().skip(start - 1).take(want) {
        let numbered = format!("{:>6}\t{line}\n", i + 1);
        if out.len() + numbered.len() > max_bytes {
            if out.is_empty() {
                let mut end = max_bytes.min(numbered.len());
                while !numbered.is_char_boundary(end) {
                    end -= 1;
                }
                #[expect(
                    clippy::string_slice,
                    reason = "end is walked back to a char boundary by the loop above"
                )]
                return format!(
                    "{}\n\n... [Line {} is {} bytes and is cut here. Read a narrower \
                     range with Bash, such as `cut -c1-2000`.]",
                    &numbered[..end],
                    i + 1,
                    line.len()
                );
            }
            out.push_str(&format!(
                "\n... [Showing lines {start}-{i} of {total}. Continue with start_line={}.]",
                i + 1
            ));
            return out;
        }
        out.push_str(&numbered);
    }
    out.pop();
    out
}

/// Cache key for the state Koda itself last wrote to a file.
///
/// Kept apart from the `:None:None` full-read entry: the staleness checks
/// consult both, and a full read's hash shouldn't be overwritten by a write the
/// model only saw as a diff. The key can't collide with a read key, whose tail
/// is always `Some(n)`/`None` pairs.
fn own_write_key(resolved: &Path) -> String {
    format!("{}:written", resolved.display())
}

/// Record the on-disk state of a file Koda just wrote via `Write` or `Edit`.
///
/// Without this, the next `Edit` finds the mtime and hash of the model's last
/// full `Read` out of date and rejects Koda's own write as a foreign
/// modification. Claude Code resets its read state after every Edit for the same
/// reason. Best-effort: if the file can't be read back the entry is left alone
/// and the staleness check falls back to the last full read.
pub(crate) async fn record_own_write(
    scope: &WriteScope<'_>,
    args: &Value,
    cache: &super::FileReadCache,
    fs: &dyn FileSystem,
) {
    let Some(path_str) = super::path_arg(args) else {
        return;
    };
    // Same resolution as `edit_file` and `validate_edit`, so the key matches.
    let Ok(resolved) = resolve_write_path(scope, path_str) else {
        return;
    };
    let Ok(meta) = tokio::fs::metadata(&resolved).await else {
        return;
    };
    let Ok(bytes) = fs.read(&resolved, None).await else {
        return;
    };
    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let entry = (bytes.len() as u64, mtime, hash);
    let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
    // Through a link, the file it leads to was written as well.
    if let Some(real) = resolved
        .canonicalize()
        .ok()
        .filter(|real| *real != resolved)
    {
        entries.insert(own_write_key(&real), entry.clone());
    }
    entries.insert(own_write_key(&resolved), entry);
}

/// Whether `content` is something the model has already seen or produced: the
/// body of its last full `Read`, or the result of Koda's last `Write`/`Edit`.
///
/// A file that matches neither was changed from outside (Bash, an editor,
/// another process). A full-read entry with an empty hash never matches.
pub(crate) fn content_is_known(
    cache: &super::FileReadCache,
    resolved: &Path,
    content: &[u8],
) -> bool {
    let hash = format!("{:x}", Sha256::digest(content));
    let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let full_key = format!("{}:None:None", resolved.display());
    // Koda's last write may have gone by the file's own name, and this by a link.
    let real = resolved.canonicalize().map(|real| own_write_key(&real));
    let keys = [Some(full_key), Some(own_write_key(resolved)), real.ok()];
    keys.iter().flatten().any(|key| {
        guard
            .get(key)
            .is_some_and(|(_, _, cached)| !cached.is_empty() && *cached == hash)
    })
}

/// Whether the file isn't as the model last read it whole, by a change that
/// isn't Koda's own. Without such a read there is nothing to tell it by.
///
/// The read's hash decides, not the mtime: a touch or an identical rewrite
/// changes nothing the model saw. A read kept without a hash goes by the mtime.
pub(crate) async fn changed_since_read(cache: &super::FileReadCache, resolved: &Path) -> bool {
    let full_key = format!("{}:None:None", resolved.display());
    let read = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&full_key)
        .map(|(_, mtime, hash)| (*mtime, !hash.is_empty()));
    match read {
        None => false,
        Some((_, true)) => match tokio::fs::read(resolved).await {
            Ok(now) => !content_is_known(cache, resolved, &now),
            Err(_) => false,
        },
        Some((read_at, false)) => tokio::fs::metadata(resolved)
            .await
            .is_ok_and(|now| now.modified().unwrap_or(SystemTime::UNIX_EPOCH) != read_at),
    }
}

/// Whether replacing the whole file would lose a change the model hasn't seen:
/// [`changed_since_read`], or, of a file only Koda's own write is known of, a
/// change since that. An `Edit` needs less: it finds its own place again.
pub(crate) async fn overwrites_a_change(cache: &super::FileReadCache, resolved: &Path) -> bool {
    if changed_since_read(cache, resolved).await {
        return true;
    }
    let known = |key: &str| {
        let entries = cache.lock().unwrap_or_else(|e| e.into_inner());
        entries
            .get(key)
            .is_some_and(|(_, _, hash)| !hash.is_empty())
    };
    if known(&format!("{}:None:None", resolved.display())) || !known(&own_write_key(resolved)) {
        return false;
    }
    let now = tokio::fs::read(resolved).await;
    now.is_ok_and(|now| !content_is_known(cache, resolved, &now))
}

/// Whether the model has seen any of `resolved`: a `Read` of it, whole or a
/// line range, or a `Write`/`Edit` Koda made to it.
///
/// `Edit` and an overwriting `Write` require this, as Claude Code's do. A model
/// that edits from search hits alone hasn't seen what surrounds them: on the
/// vault task in koda-evals, Haiku in Koda changed link examples inside a code
/// block it had only met in `Grep` output, in two runs of three.
pub(crate) fn has_seen(cache: &super::FileReadCache, resolved: &Path) -> bool {
    let prefix = format!("{}:", resolved.display());
    let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    guard.keys().any(|key| {
        key.strip_prefix(&prefix)
            .is_some_and(|tail| tail == "written" || is_read_range(tail))
    })
}

/// A read key's tail: `start:count`, each `None` or `Some(n)` (see
/// `read_file`). Checking the shape keeps `a.md` from matching `a.md:b.md`.
fn is_read_range(tail: &str) -> bool {
    let part = |p: &str| {
        p == "None"
            || p.strip_prefix("Some(")
                .and_then(|r| r.strip_suffix(')'))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    tail.split_once(':')
        .is_some_and(|(a, b)| part(a) && part(b))
}

/// What `Edit` and an overwriting `Write` say about a file the model hasn't
/// read.
pub(crate) fn not_read_message(path: &str) -> String {
    format!(
        "File '{path}' hasn't been read yet. Read it first, the whole file or at least \
         the lines you're changing, so the change starts from what's in it now: a \
         search result shows the matching lines, not what's around them."
    )
}

/// Whether something is at `path`. Asked off the turn's own thread, so that a
/// drive that doesn't answer holds up neither a stop nor anything else.
pub(crate) async fn exists(path: &Path) -> bool {
    tokio::fs::metadata(path).await.is_ok()
}

/// The text of the file an `Edit` or `Write` is about to change, read to show and
/// check the change. A pipe or a device is refused, as `Read` refuses it: it may
/// never end.
pub(crate) async fn read_before_edit(path: &Path) -> std::io::Result<String> {
    if !tokio::fs::metadata(path).await?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "it is not a regular file",
        ));
    }
    tokio::fs::read_to_string(path).await
}

/// Write content to a file, creating parent directories as needed.
/// Refuses to overwrite existing files unless `overwrite=true`.
pub async fn write_file(project_root: &Path, args: &Value, fs: &dyn FileSystem) -> Result<String> {
    write_file_in(&WriteScope::project(project_root), args, None, fs).await
}

/// Why a change through a link to a file that asks isn't made: the user would
/// be asked about the link.
pub(crate) fn refuse_hidden_target(args: &Value, scope: &WriteScope<'_>) -> Option<String> {
    let lands = crate::trust::protected_behind_a_link(
        "Write",
        args,
        scope.project_root,
        scope.notes_vault,
    )?;
    Some(format!(
        "'{}' leads through a link to {}, which needs the user's yes. Name that file itself.",
        super::path_arg(args)?,
        lands.display()
    ))
}

/// Where a change to `resolved` is written: the file itself, or the one it
/// links to. Writing puts a new file in the path's place, which would leave the
/// linked file as it was and the link gone.
///
/// The link may have been changed since the call was checked, and the call's
/// approval may let it write outside the sandbox. So where it leads is judged
/// here, on the path that is then written: only a file that asks nobody.
fn through_link(resolved: &Path, args: &Value, scope: &WriteScope<'_>) -> Result<PathBuf> {
    if let Some(why) = refuse_hidden_target(args, scope) {
        anyhow::bail!(why);
    }
    let is_link = std::fs::symlink_metadata(resolved).is_ok_and(|meta| meta.is_symlink());
    let Some(target) = is_link.then(|| resolved.canonicalize().ok()).flatten() else {
        return Ok(resolved.to_path_buf());
    };
    koda_sandbox::fs::verify_mutation_safe(&target, &write_roots(scope))
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let real = json!({ "file_path": target });
    let place = crate::trust::edit_target("Write", &real, scope.project_root, scope.notes_vault);
    if !matches!(place, crate::trust::EditTarget::Free) {
        anyhow::bail!(
            "{} is a link to {}. Name that file itself.",
            resolved.display(),
            target.display()
        );
    }
    Ok(target)
}

/// [`write_file`] in `scope`, which may take in the notes vault. With `cache`,
/// a file changed since the model read it isn't overwritten.
pub async fn write_file_in(
    scope: &WriteScope<'_>,
    args: &Value,
    cache: Option<&super::FileReadCache>,
    fs: &dyn FileSystem,
) -> Result<String> {
    let path_str =
        super::path_arg(args).ok_or_else(|| anyhow::anyhow!("Missing 'file_path' argument"))?;
    let content = args["content"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing 'content' argument"))?;
    let overwrite = args["overwrite"].as_bool().unwrap_or(false);

    let resolved = resolve_write_path(scope, path_str)?;

    // #1281: re-verify the resolved path against canonicalized allowed
    // roots so a symlink at the final component or any parent dir
    // can't escape the project. safe_resolve_path is purely logical
    // (no canonicalize) and is blind to symlinks. The two checks layer:
    // safe_resolve_path catches literal `../etc/passwd` style escapes
    // (works for non-existing files), verify_mutation_safe catches
    // symlink escapes (requires walking the existing FS).
    koda_sandbox::fs::verify_mutation_safe(&resolved, &write_roots(scope))
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    // Overwrite protection: refuse to clobber existing files without explicit opt-in.
    let already_exists = fs.stat(&resolved).await.is_ok();
    if already_exists && !overwrite {
        anyhow::bail!(
            "File '{}' already exists. Set overwrite=true to replace it, \
             or use Edit for targeted changes.",
            path_str
        );
    }

    // Checked before the approval, which can take a while; so again now.
    if already_exists
        && let Some(cache) = cache
        && overwrites_a_change(cache, &resolved).await
    {
        anyhow::bail!(
            "File '{path_str}' has changed on disk since you last read it. Read it again \
             before you replace it."
        );
    }

    // Delegate write (+ parent-dir creation) to the FileSystem impl.
    fs.write(&through_link(&resolved, args, scope)?, content.as_bytes())
        .await
        .map_err(|e| anyhow::anyhow!("Failed to write {}: {}", resolved.display(), e))?;

    Ok(format!(
        "Written {} bytes to {}",
        content.len(),
        resolved.display()
    ))
}

/// Convert a byte offset in `content` to a 1-based line number.
fn byte_offset_to_line(content: &str, offset: usize) -> usize {
    content.as_bytes()[..offset.min(content.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

/// Whether every line of `text` opens with a Read line-number prefix: spaces,
/// digits, then a tab.
fn has_line_number_prefixes(text: &str) -> bool {
    text.lines().all(|line| {
        let rest = line.trim_start_matches(' ');
        let after_digits = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        after_digits.len() < rest.len() && after_digits.starts_with('\t')
    })
}

/// Return the 1-based line numbers of every occurrence of `needle` in `haystack`.
fn match_line_numbers(haystack: &str, needle: &str) -> Vec<usize> {
    haystack
        .match_indices(needle)
        .map(|(offset, _)| byte_offset_to_line(haystack, offset))
        .collect()
}

/// What a call without `old_str` is told. It says what to send because this is
/// how a model recovers from guessing the shape, or from an older thread's.
pub(super) const MISSING_OLD_STR: &str = "Missing 'old_str' argument. Edit takes 'file_path', \
     'old_str' and 'new_str' as plain top-level strings, one change per call.";

/// `content` with Edit's replacement made, and the lines Edit reports about
/// it: an exact match (every one with `replace_all`), else one match that
/// ignores trailing whitespace. The Edit tool and its preview both call this,
/// so what Koda shows before an edit is what the edit writes.
pub(crate) fn apply_edit(
    content: &str,
    old_str: &str,
    new_str: &str,
    replace_all: bool,
    path_str: &str,
) -> Result<(String, Vec<String>)> {
    // Here as well as in Edit, since the preview calls this without it:
    // every position matches an empty string, and `replace_all` would put
    // `new_str` between every two bytes of the file.
    if old_str.is_empty() {
        anyhow::bail!("'old_str' cannot be empty");
    }
    let mut content = content.to_string();
    let mut changes = Vec::new();

    // ── Exact match path ─────────────────────────────────────────────────────────────
    if content.contains(old_str) {
        let count = content.matches(old_str).count();

        if replace_all {
            content = replace_exact(&content, old_str, new_str);
            for line in old_str.lines() {
                changes.push(format!("-{line}"));
            }
            for line in new_str.lines() {
                changes.push(format!("+{line}"));
            }
            if count > 1 {
                changes.push(format!("({count} occurrences replaced)"));
            }
        } else if count > 1 {
            // Multiple exact matches: report line numbers so the model
            // can tighten the snippet in one shot (Claude Code strategy).
            let lines = match_line_numbers(&content, old_str);
            let line_list = lines
                .iter()
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            anyhow::bail!(
                "'old_str' matches {count} times in '{}' \
                 (at lines {line_list}). Set replace_all=true to replace \
                 every occurrence, or expand the snippet to uniquely \
                 identify the one you want.",
                path_str
            );
        } else {
            content = replace_exact(&content, old_str, new_str);
            for line in old_str.lines() {
                changes.push(format!("-{line}"));
            }
            for line in new_str.lines() {
                changes.push(format!("+{line}"));
            }
        }
    } else {
        // ── Fuzzy fallback (trailing-whitespace-normalized) ──────────
        let ranges = super::fuzzy::fuzzy_match_ranges(old_str, &content);
        match ranges.len() {
            0 if has_line_number_prefixes(old_str) => anyhow::bail!(
                "'old_str' not found in '{}'. It starts each line with a line number \
                 and a tab, as Read shows them; those aren't in the file. Use only the \
                 text after the tab.",
                path_str
            ),
            0 => anyhow::bail!(
                "'old_str' not found in '{}'. \
                 Read the file first to get the exact text.",
                path_str
            ),
            1 => {
                let r = ranges.into_iter().next().unwrap();
                for line in old_str.lines() {
                    changes.push(format!("-{line}"));
                }
                for line in new_str.lines() {
                    changes.push(format!("+{line}"));
                }
                changes.push("(fuzzy match: trailing whitespace ignored)".into());
                let spliced = splice_lines(&content, r, new_str);
                content = spliced;
            }
            n => anyhow::bail!(
                "'old_str' is ambiguous — {n} fuzzy matches \
                 in '{}' (at lines {}). Use a more specific snippet.",
                path_str,
                ranges
                    .iter()
                    .map(|r| byte_offset_to_line(&content, r.start).to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    Ok((content, changes))
}

/// Exact matches are either unique or all requested. Choose the ending per match.
fn replace_exact(content: &str, old: &str, new: &str) -> String {
    if old.contains('\n') || !new.contains('\n') || !content.contains("\r\n") {
        return content.replace(old, new);
    }

    let crlf = new.replace("\r\n", "\n").replace('\n', "\r\n");
    let mut output = String::with_capacity(content.len());
    let mut use_crlf = false;
    for line in content.split_inclusive('\n') {
        // An unterminated last line inherits the previous line's ending.
        if line.ends_with('\n') {
            use_crlf = line.ends_with("\r\n");
        }
        if line.contains(old) {
            output.push_str(&line.replace(old, if use_crlf { &crlf } else { new }));
        } else {
            output.push_str(line);
        }
    }
    output
}

/// Put `new_str` in place of the lines at `range`, with their line endings.
/// `Read` shows no `\r`, so the model can't know of them.
#[expect(
    clippy::string_slice,
    reason = "fuzzy ranges start and end at line starts or '\\n' positions, and `\\r` is ASCII: char boundaries"
)]
fn splice_lines(content: &str, range: std::ops::Range<usize>, new_str: &str) -> String {
    let (before, replaced) = (&content[..range.start], &content[range.start..]);
    let crlf = match replaced.find('\n') {
        Some(end) => replaced[..end].ends_with('\r'),
        // The last line of a file has no ending of its own.
        None => before.ends_with("\r\n"),
    };
    // A range without the last line's `\n` has its `\r`, which belongs to it.
    let mut after = &content[range.end..];
    if after.starts_with('\n') && content[range.clone()].ends_with('\r') {
        after = &content[range.end - 1..];
    }
    if crlf {
        let new_str = new_str.replace("\r\n", "\n").replace('\n', "\r\n");
        format!("{before}{new_str}{after}")
    } else {
        format!("{before}{new_str}{after}")
    }
}

/// Apply targeted find-and-replace edits to an existing file.
///
/// Staleness check: if the model previously read this file (full read) the
/// cached SHA-256 is compared against the current on-disk hash before any
/// write.  A mismatch means an external process (bash, the user, another
/// agent) changed the file since the model last saw it — the edit is
/// rejected so the model can re-read and retry with fresh text.
pub async fn edit_file(
    project_root: &Path,
    args: &Value,
    cache: &super::FileReadCache,
    fs: &dyn FileSystem,
) -> Result<String> {
    edit_file_in(&WriteScope::project(project_root), args, cache, fs).await
}

/// [`edit_file`] in `scope`, which may take in the notes vault.
pub async fn edit_file_in(
    scope: &WriteScope<'_>,
    args: &Value,
    cache: &super::FileReadCache,
    fs: &dyn FileSystem,
) -> Result<String> {
    let path_str =
        super::path_arg(args).ok_or_else(|| anyhow::anyhow!("Missing 'file_path' argument"))?;
    let old_str = args["old_str"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!(MISSING_OLD_STR))?;
    let new_str = args["new_str"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing 'new_str' argument"))?;
    if old_str.is_empty() {
        anyhow::bail!("'old_str' cannot be empty");
    }
    let replace_all = args["replace_all"].as_bool().unwrap_or(false);

    let resolved = resolve_write_path(scope, path_str)?;

    // #1281: symlink-aware re-check (see write_file for why).
    koda_sandbox::fs::verify_mutation_safe(&resolved, &write_roots(scope))
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    let raw_bytes = fs
        .read(&resolved, None)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to read {}: {}", resolved.display(), e))?;
    let content = String::from_utf8(raw_bytes)
        .map_err(|e| anyhow::anyhow!("File '{}' is not valid UTF-8: {}", path_str, e))?;

    // ── Staleness check (SHA-256, Gemini CLI strategy) ────────────────────
    //
    // The full-read cache key matches what read_file stores for a whole-file
    // read (start_line=None, num_lines=None).  If we have a cached hash for
    // this file and the on-disk content matches neither that read nor Koda's
    // own last Write/Edit (`record_own_write`), an external change (bash, the
    // user, another agent) happened since the model last saw it.  Reject the
    // edit so the model re-reads instead of clobbering changes.
    let full_key = format!("{}:None:None", resolved.display());
    let has_full_read_hash = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&full_key)
        .is_some_and(|(_, _, hash)| !hash.is_empty());
    if has_full_read_hash && !content_is_known(cache, &resolved, content.as_bytes()) {
        anyhow::bail!(
            "File '{}' has changed on disk since you last read it \
             (SHA-256 mismatch). Re-read the file to get the current \
             content before editing.",
            path_str
        );
    }
    // ──────────────────────────────────────────────────────────────────────

    let (content, changes) = apply_edit(&content, old_str, new_str, replace_all, path_str)?;

    fs.write(&through_link(&resolved, args, scope)?, content.as_bytes())
        .await
        .map_err(|e| anyhow::anyhow!("Failed to write {}: {}", resolved.display(), e))?;

    Ok(format!(
        "Applied edit to {}\n{}",
        resolved.display(),
        changes.join("\n")
    ))
}

/// List files in a directory, respecting .gitignore.
/// Entry cap is set by `OutputCaps` (context-scaled).
///
/// ## Output format (#1094)
///
/// Every output begins with a one-line header naming the directory
/// that was listed:
///
/// ```text
/// Listing: /Users/lijun/repo (17 entries)
/// d monitor
/// d math_puzzles
///   README.md
/// ...
/// ```
///
/// The header is essential when the model fires several `List` calls
/// in parallel: pre-#1094 the outputs were unattributable bare
/// basenames, and an `(empty directory)` reply could not be matched
/// to a request. The header costs one extra line per call and makes
/// every reply self-identifying.
///
/// Entries are sorted: directories first, then files, alphabetical
/// within each group. This is stable across runs and across
/// filesystems (pre-#1094 the order was whatever the OS returned
/// from `read_dir`, which differs between APFS, ext4, and tmpfs).
pub async fn list_files(
    project_root: &Path,
    args: &Value,
    max_entries: usize,
    fs: &dyn FileSystem,
) -> Result<String> {
    let path_str = super::path_arg(args).unwrap_or(".");
    let recursive = args["recursive"].as_bool().unwrap_or(false);
    let resolved = resolve_read_path(project_root, path_str)?;
    // (is_dir, display_name) pairs so we can sort directories-first,
    // alphabetical, before formatting with the "d " / "  " prefix.
    // Sorting on the formatted strings would put files ("  foo")
    // before directories ("d foo") because space (0x20) < 'd' (0x64),
    // which is the opposite of what we want.
    let listed = fs.list(&resolved, recursive, max_entries).await?;
    let total_count = listed.len();
    let mut entries: Vec<(bool, String)> = listed
        .into_iter()
        .map(|entry| {
            let shown = match recursive {
                true => entry.path.strip_prefix(project_root).unwrap_or(&entry.path),
                false => entry.path.strip_prefix(&resolved).unwrap_or(&entry.path),
            };
            (entry.is_dir, shown.display().to_string())
        })
        .collect();

    // Sort: directories first (true > false reversed), then alphabetical.
    // Stable sort preserves insertion order for ties, which doesn't
    // matter once we sort by name too — every output is fully
    // determined by the directory contents.
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let header = format!("Listing: {}", resolved.display());

    if entries.is_empty() {
        Ok(format!("{header}\n(empty directory)"))
    } else {
        let formatted: Vec<String> = entries
            .into_iter()
            .map(|(is_dir, name)| {
                let prefix = if is_dir { "d " } else { "  " };
                format!("{prefix}{name}")
            })
            .collect();
        let header = format!("{header} ({total_count} entries)");
        if total_count >= max_entries {
            Ok(format!(
                "{header}\n{}\n\n... [CAPPED at {max_entries} entries. Use a subdirectory path to narrow results.]",
                formatted.join("\n")
            ))
        } else {
            Ok(format!("{header}\n{}", formatted.join("\n")))
        }
    }
}

// =============================================================
// Tool trait implementations (#1265 item 5, PR-4/N).
//
// Each struct delegates to the corresponding free function above
// — the functions stay public because tests in `tests/suite/file_tools_test.rs`
// call them directly. The structs are the canonical entry point
// for production dispatch (via `ToolCatalog::get_tool` → `Tool::execute`).
//
// Why structs *and* free functions, instead of moving the bodies
// into the trait impl?
//
//   1. Test stability. `tests/suite/file_tools_test.rs` exercises
//      `file_tools::edit_file` directly with custom fixtures. Moving
//      the body into a trait method would force test churn for no
//      win — the existing tests already cover the bodies and
//      changing them is out of scope for this PR.
//   2. Optionality. Other code paths (e.g. future scripted
//      pre/post hooks) may want to call the file-op functions
//      without going through the trait. Keeping them public costs
//      nothing.
//   3. Reviewability. This PR's diff stays focused on "add the
//      trait seam"; the trait impls are mechanical 4-line forwarders
//      that any reviewer can read top-to-bottom.
//
// `definition()` for each struct re-derives its definition from the
// existing `definitions()` aggregator — single source of truth, no
// risk of drift. We `expect()` because the names are compile-time
// literals that `definitions()` is *required* to contain (an unwrap
// here would crash on registry construction, which is exactly when
// you want to find out).
// =============================================================

use crate::tools::{Tool, ToolEffect, ToolExecCtx, ToolResult};
use async_trait::async_trait;

/// Helper for the trait impls below — looks up a definition by
/// name from the centralized `definitions()` aggregator. Panics if
/// the name isn't registered, which can only happen if `definitions()`
/// drifted out of sync with the structs below — a bug worth crashing
/// the registry's construction over.
fn def(name: &str) -> ToolDefinition {
    definitions()
        .into_iter()
        .find(|d| d.name == name)
        .unwrap_or_else(|| panic!("file_tools::definitions() is missing {name:?}"))
}

/// `Read` — read a file's contents.
pub struct ReadTool;

#[async_trait]
impl Tool for ReadTool {
    fn name(&self) -> &'static str {
        "Read"
    }
    fn definition(&self) -> ToolDefinition {
        def("Read")
    }
    fn classify(&self, _args: &Value) -> ToolEffect {
        ToolEffect::ReadOnly
    }
    async fn execute(&self, ctx: &ToolExecCtx<'_>, args: &Value) -> ToolResult {
        let r = read_text_or_image(
            ctx.project_root,
            args,
            ctx.read_cache,
            ctx.fs,
            ctx.caps.tool_result_chars,
        )
        .await;
        match r {
            Ok(ReadOutput::Image {
                path,
                media_type,
                bytes,
            }) => read_image(&path, media_type, bytes, ctx.takes_images),
            Ok(ReadOutput::Notebook { path, notebook }) => {
                match rendered_notebook(
                    &path,
                    &notebook,
                    ctx.takes_images,
                    ctx.caps.tool_result_chars,
                ) {
                    Ok(rendered) => ToolResult {
                        output: rendered.text,
                        success: true,
                        full_output: None,
                        images: rendered.images,
                        exit_code: None,
                    },
                    Err(e) => crate::tools::wrap_result(Err(e)),
                }
            }
            Ok(ReadOutput::Pdf { path, bytes }) => {
                match super::pdf::read(
                    &path,
                    bytes,
                    args["pages"].as_str(),
                    ctx.takes_pdfs,
                    ctx.takes_images,
                    ctx.caps.tool_result_chars,
                )
                .await
                {
                    Ok((output, media)) => ToolResult {
                        output,
                        success: true,
                        full_output: None,
                        images: media,
                        exit_code: None,
                    },
                    Err(e) => crate::tools::wrap_result(Err(e)),
                }
            }
            Ok(ReadOutput::Text(text)) => crate::tools::wrap_result(Ok(text)),
            Err(e) => crate::tools::wrap_result(Err(e)),
        }
    }
}

/// A notebook's cells, refused as Claude Code's Read refuses them when they
/// come to more than 256 KB or more than one result holds (`max_bytes`),
/// with how to read part of it instead.
fn rendered_notebook(
    path: &str,
    notebook: &Value,
    takes_images: bool,
    max_bytes: usize,
) -> Result<super::notebook::Rendered> {
    let rendered = super::notebook::render(notebook, takes_images);
    let limit = super::notebook::MAX_RENDERED_BYTES.min(max_bytes);
    if rendered.text.len() > limit {
        anyhow::bail!(
            "{path}'s cells come to {} KB, more than one read returns ({} KB). Read \
             part of it with Bash, such as `jq '.cells[0:20]' {path}`, or its JSON with \
             start_line and num_lines.",
            rendered.text.len() / 1024,
            limit / 1024
        );
    }
    Ok(rendered)
}

/// Read's result for an image file: the image itself where the model takes
/// images, as Claude Code's Read returns "visual content that Claude can
/// see", scaled and recompressed to the model's limits; else a refusal that
/// says why.
fn read_image(path: &str, media_type: &str, bytes: Vec<u8>, takes_images: bool) -> ToolResult {
    if !takes_images {
        return crate::tools::wrap_result(Err(anyhow::anyhow!(
            "{path} is an image, and this model doesn't take images. Inspect it with \
             Bash instead, such as `file {path}`, or ask the user to switch to a model \
             that does."
        )));
    }
    match super::media::prepare_image(bytes, media_type) {
        Ok(prepared) => ToolResult {
            output: format!("{path}: an image, {}.", prepared.description),
            success: true,
            full_output: None,
            images: vec![prepared.image],
            exit_code: None,
        },
        Err(e) => crate::tools::wrap_result(Err(anyhow::anyhow!(
            "{path} looks like an image but can't be read as one: {e}"
        ))),
    }
}

/// `Write` — create or overwrite a file.
pub struct WriteTool;

#[async_trait]
impl Tool for WriteTool {
    fn name(&self) -> &'static str {
        "Write"
    }
    fn definition(&self) -> ToolDefinition {
        def("Write")
    }
    fn classify(&self, _args: &Value) -> ToolEffect {
        ToolEffect::LocalMutation
    }
    async fn execute(&self, ctx: &ToolExecCtx<'_>, args: &Value) -> ToolResult {
        let r = write_file_in(&ctx.write_scope(), args, Some(ctx.read_cache), ctx.fs).await;
        crate::tools::wrap_result(r)
    }
}

/// `Edit` — in-place find/replace edit on an existing file.
pub struct EditTool;

#[async_trait]
impl Tool for EditTool {
    fn name(&self) -> &'static str {
        "Edit"
    }
    fn definition(&self) -> ToolDefinition {
        def("Edit")
    }
    fn classify(&self, _args: &Value) -> ToolEffect {
        ToolEffect::LocalMutation
    }
    async fn execute(&self, ctx: &ToolExecCtx<'_>, args: &Value) -> ToolResult {
        let r = edit_file_in(&ctx.write_scope(), args, ctx.read_cache, ctx.fs).await;
        crate::tools::wrap_result(r)
    }
}

/// `List` — directory listing.
pub struct ListTool;

#[async_trait]
impl Tool for ListTool {
    fn name(&self) -> &'static str {
        "List"
    }
    fn definition(&self) -> ToolDefinition {
        def("List")
    }
    fn classify(&self, _args: &Value) -> ToolEffect {
        ToolEffect::ReadOnly
    }
    async fn execute(&self, ctx: &ToolExecCtx<'_>, args: &Value) -> ToolResult {
        let r = list_files(ctx.project_root, args, ctx.caps.list_entries, ctx.fs).await;
        crate::tools::wrap_result(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use koda_sandbox::fs::LocalFileSystem;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// Large enough that no test here hits it by accident.
    const TEST_CAP: usize = 40_000;

    fn cache() -> super::super::FileReadCache {
        std::sync::Arc::new(Mutex::new(HashMap::new()))
    }

    fn fs() -> LocalFileSystem {
        LocalFileSystem::new()
    }

    // ── Read ─────────────────────────────────────────────────────

    #[tokio::test]
    async fn read_file_basic() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("hello.txt");
        std::fs::write(&f, "line1\nline2\nline3").unwrap();

        let args = json!({"file_path": f.to_string_lossy()});
        let result = read_file(tmp.path(), &args, &cache(), &fs(), TEST_CAP)
            .await
            .unwrap();
        assert!(result.contains("line1"));
        assert!(result.contains("line3"));
    }

    #[tokio::test]
    async fn read_file_with_line_range() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("lines.txt");
        let content: String = (1..=100).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&f, &content).unwrap();

        let args = json!({"file_path": f.to_string_lossy(), "start_line": 50, "num_lines": 3});
        let result = read_file(tmp.path(), &args, &cache(), &fs(), TEST_CAP)
            .await
            .unwrap();
        assert!(result.contains("line 50"));
        assert!(result.contains("line 52"));
        assert!(!result.contains("line 53"));
    }

    #[tokio::test]
    async fn read_file_nonexistent_returns_error() {
        let tmp = tempfile::tempdir().unwrap();
        let args = json!({"file_path": "does_not_exist.txt"});
        let result = read_file(tmp.path(), &args, &cache(), &fs(), TEST_CAP).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn read_file_missing_path_arg_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let args = json!({});
        let result = read_file(tmp.path(), &args, &cache(), &fs(), TEST_CAP).await;
        assert!(result.is_err());
        assert!(
            result.unwrap_err().to_string().contains("file_path"),
            "should mention missing param"
        );
    }

    #[tokio::test]
    async fn read_file_large_file_truncates() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("big.txt");
        let content = "x".repeat(30_000);
        std::fs::write(&f, &content).unwrap();

        let args = json!({"file_path": f.to_string_lossy()});
        let result = read_file(tmp.path(), &args, &cache(), &fs(), 20_000)
            .await
            .unwrap();
        assert!(
            result.contains("Line 1 is 30000 bytes and is cut here"),
            "{result}"
        );
        assert!(result.len() < 25_000);
    }

    #[tokio::test]
    async fn read_file_numbers_every_line() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("hello.txt");
        std::fs::write(&f, "line1\n\tindented\nline3\n").unwrap();

        let args = json!({"file_path": f.to_string_lossy()});
        let result = read_file(tmp.path(), &args, &cache(), &fs(), TEST_CAP)
            .await
            .unwrap();
        assert_eq!(result, "     1\tline1\n     2\t\tindented\n     3\tline3");
    }

    /// `start_line` alone reads to the end. It used to be ignored, so the
    /// model got the file from line 1 again.
    #[tokio::test]
    async fn read_file_start_line_alone_reads_to_the_end() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("lines.txt");
        let content: String = (1..=10).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&f, &content).unwrap();

        let args = json!({"file_path": f.to_string_lossy(), "start_line": 9});
        let result = read_file(tmp.path(), &args, &cache(), &fs(), TEST_CAP)
            .await
            .unwrap();
        assert_eq!(result, "     9\tline 9\n    10\tline 10");
    }

    #[tokio::test]
    async fn read_file_too_long_says_where_to_continue() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("lines.txt");
        let content: String = (1..=1000).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&f, &content).unwrap();

        let args = json!({"file_path": f.to_string_lossy()});
        let result = read_file(tmp.path(), &args, &cache(), &fs(), 1_000)
            .await
            .unwrap();
        let shown = result.lines().filter(|l| l.contains("\tline ")).count();
        assert!(shown > 10, "{result}");
        assert!(
            result.ends_with(&format!(
                "[Showing lines 1-{shown} of 1000. Continue with start_line={}.]",
                shown + 1
            )),
            "{result}"
        );
    }

    /// A binary file is refused with what it is, not decoded into noise, as
    /// Claude Code's Read refuses one; text in another encoding still reads.
    #[tokio::test]
    async fn read_file_refuses_a_binary_file_and_says_what_it_is() {
        let tmp = tempfile::tempdir().unwrap();
        for (name, bytes, kind) in [
            ("shot.png", &b"\x89PNG\r\n\x1a\nxxxx"[..], "an image"),
            ("doc.pdf", &b"%PDF-1.7\n"[..], "a PDF"),
            ("book.xlsx", &b"PK\x03\x04rest"[..], "an archive"),
            ("blob.bin", &b"abc\0def"[..], "a binary file"),
        ] {
            std::fs::write(tmp.path().join(name), bytes).unwrap();
            let args = json!({"file_path": name});
            let error = read_file(tmp.path(), &args, &cache(), &fs(), TEST_CAP)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains(kind), "{name}: {error}");
            assert!(error.contains("Bash"), "{name}: {error}");
        }
        std::fs::write(tmp.path().join("latin1.txt"), b"caf\xe9\n").unwrap();
        let args = json!({"file_path": "latin1.txt"});
        let text = read_file(tmp.path(), &args, &cache(), &fs(), TEST_CAP)
            .await
            .unwrap();
        assert!(text.starts_with("     1\tcaf"), "{text}");
    }

    #[tokio::test]
    async fn read_file_past_the_end_says_how_long_the_file_is() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("lines.txt");
        std::fs::write(&f, "a\nb\n").unwrap();

        let args = json!({"file_path": f.to_string_lossy(), "start_line": 5});
        let result = read_file(tmp.path(), &args, &cache(), &fs(), TEST_CAP)
            .await
            .unwrap();
        assert_eq!(
            result,
            "The file has 2 lines; start_line 5 is past the end."
        );
    }

    #[tokio::test]
    async fn read_file_returns_a_file_that_fits_the_cap_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("big.txt");
        let content = "x".repeat(30_000);
        std::fs::write(&f, &content).unwrap();

        let args = json!({"file_path": f.to_string_lossy()});
        let cap = crate::output_caps::OutputCaps::for_context(1_000_000).tool_result_chars;
        let result = read_file(tmp.path(), &args, &cache(), &fs(), cap)
            .await
            .unwrap();
        assert_eq!(result, format!("     1\t{content}"));
    }

    #[tokio::test]
    async fn read_file_can_reach_outside_project_root() {
        // Reads are unrestricted (docs/src/sandbox.md).
        // Create: /tmp/outer/secret.txt and /tmp/outer/project/
        // Then read "../secret.txt" from project/.
        let outer = tempfile::tempdir().unwrap();
        let secret = outer.path().join("secret.txt");
        std::fs::write(&secret, "outer content").unwrap();
        let project = outer.path().join("project");
        std::fs::create_dir_all(&project).unwrap();

        let args = json!({"file_path": "../secret.txt"});
        let result = read_file(&project, &args, &cache(), &fs(), TEST_CAP).await;
        assert!(
            result.is_ok(),
            "read outside project root should succeed; got: {:?}",
            result
        );
        assert!(result.unwrap().contains("outer content"));
    }

    // ── Write ────────────────────────────────────────────────────

    #[tokio::test]
    async fn write_file_creates_new() {
        let tmp = tempfile::tempdir().unwrap();
        let args = json!({"file_path": "new_file.txt", "content": "hello world"});
        let result = write_file(tmp.path(), &args, &fs()).await.unwrap();
        assert!(result.contains("Written"));
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("new_file.txt")).unwrap(),
            "hello world"
        );
    }

    #[tokio::test]
    async fn write_file_creates_parent_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let args = json!({"file_path": "a/b/c/deep.txt", "content": "nested"});
        write_file(tmp.path(), &args, &fs()).await.unwrap();
        assert!(tmp.path().join("a/b/c/deep.txt").exists());
    }

    #[tokio::test]
    async fn write_file_refuses_overwrite_without_flag() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("existing.txt");
        std::fs::write(&f, "original").unwrap();

        let args = json!({"file_path": "existing.txt", "content": "replaced"});
        let result = write_file(tmp.path(), &args, &fs()).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("already exists"));
        // File should be unchanged.
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "original");
    }

    #[tokio::test]
    async fn write_file_overwrites_with_flag() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("overwrite_me.txt");
        std::fs::write(&f, "old").unwrap();

        let args = json!({"file_path": "overwrite_me.txt", "content": "new", "overwrite": true});
        write_file(tmp.path(), &args, &fs()).await.unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "new");
    }

    // ── Edit ─────────────────────────────────────────────────────

    #[tokio::test]
    async fn edit_file_single_replacement() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("edit_me.txt");
        std::fs::write(&f, "hello world\nfoo bar").unwrap();

        let args = json!({
            "file_path": "edit_me.txt",
            "old_str": "foo", "new_str": "baz"
        });
        let result = edit_file(tmp.path(), &args, &cache(), &fs()).await.unwrap();
        assert!(result.contains("Applied edit"));
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "hello world\nbaz bar");
    }

    #[tokio::test]
    async fn edit_file_replace_all() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("multi.txt");
        std::fs::write(&f, "aaa bbb aaa ccc aaa").unwrap();

        let args = json!({
            "file_path": "multi.txt",
            "old_str": "aaa", "new_str": "zzz", "replace_all": true
        });
        let result = edit_file(tmp.path(), &args, &cache(), &fs()).await.unwrap();
        assert!(result.contains("3 occurrences"));
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "zzz bbb zzz ccc zzz");
    }

    /// Multi-match without replace_all must now error with line numbers instead
    /// of silently clobbering the first occurrence.
    #[tokio::test]
    async fn edit_file_ambiguous_multibyte_target_errors_without_a_panic() {
        for (target, contents) in [
            ("é", "é one\né two\n"),
            ("界", "界 one\n界 two\n"),
            ("🐻", "🐻 one\n🐻 two\n"),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let f = tmp.path().join("unicode.txt");
            std::fs::write(&f, contents).unwrap();

            let args = json!({
                "file_path": "unicode.txt",
                "old_str": target, "new_str": "E"
            });
            let err = edit_file(tmp.path(), &args, &cache(), &fs())
                .await
                .unwrap_err();
            assert!(err.to_string().contains("matches 2 times"), "{err}");
            assert_eq!(std::fs::read_to_string(&f).unwrap(), contents);
        }
    }

    /// A read always returns the file. Whether the text is still in this
    /// agent's history isn't knowable here: another agent may have made the
    /// first read, and compaction may have removed it.
    #[tokio::test]
    async fn read_file_twice_returns_the_contents_both_times() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("cached.txt"), "the contents").unwrap();
        let shared = cache();
        let args = json!({"file_path": "cached.txt"});

        for _ in 0..2 {
            let output = read_file(tmp.path(), &args, &shared, &fs(), TEST_CAP)
                .await
                .unwrap();
            assert!(output.contains("the contents"), "{output}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn edit_file_keeps_an_executable_script_executable() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("script.sh");
        std::fs::write(&f, "before").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();

        let args = json!({
            "file_path": "script.sh",
            "old_str": "before", "new_str": "after"
        });
        edit_file(tmp.path(), &args, &cache(), &fs()).await.unwrap();

        let mode = std::fs::metadata(&f).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    #[tokio::test]
    async fn edit_file_multi_match_errors_with_line_numbers() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("multi_match.txt");
        std::fs::write(&f, "aaa\nbbb\naaa").unwrap();

        let args = json!({
            "file_path": "multi_match.txt",
            "old_str": "aaa", "new_str": "zzz"
        });
        let err = edit_file(tmp.path(), &args, &cache(), &fs())
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("matches 2 times"), "expected count: {msg}");
        assert!(
            msg.contains("lines"),
            "expected line numbers mention: {msg}"
        );
        // File must be untouched
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "aaa\nbbb\naaa");
    }

    #[tokio::test]
    async fn edit_file_not_found_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("edit_me.txt");
        std::fs::write(&f, "hello world").unwrap();

        let args = json!({
            "file_path": "edit_me.txt",
            "old_str": "not here", "new_str": "x"
        });
        let result = edit_file(tmp.path(), &args, &cache(), &fs()).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("not found"));
    }

    /// An `old_str` copied with Read's line-number prefixes says what's wrong.
    #[tokio::test]
    async fn edit_file_names_copied_line_numbers() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("edit_me.txt"), "hello\nworld\n").unwrap();

        let args = json!({
            "file_path": "edit_me.txt",
            "old_str": "     1\thello\n     2\tworld", "new_str": "x"
        });
        let err = edit_file(tmp.path(), &args, &cache(), &fs())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("Use only the text after the tab"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn edit_file_empty_old_str_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("edit.txt");
        std::fs::write(&f, "content").unwrap();

        let args = json!({
            "file_path": "edit.txt",
            "old_str": "", "new_str": "x"
        });
        let result = edit_file(tmp.path(), &args, &cache(), &fs()).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("empty"));
    }

    /// The shape Edit used to take, and the broken string Haiku and Sonnet
    /// sent for it. Either way the error says what to send instead.
    #[tokio::test]
    async fn edit_file_explains_a_call_without_old_str() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("old_shape.txt"), "alpha").unwrap();

        for replacements in [
            json!([{"old_str": "alpha", "new_str": "ALPHA"}]),
            json!("[{\"old_str\">alpha"),
        ] {
            let args = json!({"file_path": "old_shape.txt", "replacements": replacements});
            let err = edit_file(tmp.path(), &args, &cache(), &fs())
                .await
                .unwrap_err()
                .to_string();
            assert_eq!(err, MISSING_OLD_STR);
        }
    }

    #[test]
    fn the_edit_schema_takes_plain_strings() {
        let tools = definitions();
        let edit = tools.iter().find(|t| t.name == "Edit").unwrap();
        let properties = &edit.parameters["properties"];
        for name in ["file_path", "old_str", "new_str"] {
            assert_eq!(properties[name]["type"], "string", "{name}");
        }
        assert_eq!(properties["replace_all"]["type"], "boolean");
        assert!(properties.get("replacements").is_none());
    }

    /// Staleness guard: if the read cache has a SHA-256 for a file and the
    /// file changes on disk, edit_file must reject the write.
    #[tokio::test]
    async fn edit_file_staleness_check_rejects_changed_file() {
        use sha2::{Digest, Sha256};

        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("staleness.txt");
        let original = "line one\nline two\n";
        std::fs::write(&f, original).unwrap();

        // Simulate a prior full read: store the hash of `original` in the cache.
        let hash = format!("{:x}", Sha256::digest(original.as_bytes()));
        let key = format!("{}:None:None", f.display());
        let c = cache();
        {
            let mut g = c.lock().unwrap();
            g.insert(
                key,
                (original.len() as u64, std::time::SystemTime::now(), hash),
            );
        }

        // An external agent now changes the file.
        std::fs::write(&f, "completely different content\n").unwrap();

        // Edit must be rejected with a staleness error.
        let args = json!({
            "file_path": "staleness.txt",
            "old_str": "line one", "new_str": "LINE ONE"
        });
        let err = edit_file(tmp.path(), &args, &c, &fs()).await.unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("changed on disk") || msg.contains("SHA-256"),
            "expected staleness error: {msg}"
        );
        // File must still have the external-agent content, not the edit.
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "completely different content\n"
        );

        // Nor does an overwrite, before the approval or after it.
        let args = json!({"file_path": "staleness.txt", "content": "mine", "overwrite": true});
        let scope = WriteScope::project(tmp.path());
        let err = write_file_in(&scope, &args, Some(&c), &fs()).await;
        assert!(err.unwrap_err().to_string().contains("changed on disk"));
        let why = crate::tools::validate::validate_write(&args, &scope, Some(&c), None, None).await;
        assert!(why.is_some_and(|why| why.contains("modified on disk")));
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "completely different content\n"
        );
        // Koda's own last write is known.
        record_own_write(&scope, &args, &c, &fs()).await;
        write_file_in(&scope, &args, Some(&c), &fs()).await.unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "mine");
        // Changed since, of a file the model wrote and never read.
        let c = cache();
        record_own_write(&scope, &args, &c, &fs()).await;
        std::fs::write(&f, "the user's").unwrap();
        assert!(write_file_in(&scope, &args, Some(&c), &fs()).await.is_err());
        // Text in another encoding, read whole, can be replaced.
        std::fs::write(&f, b"caf\xe9").unwrap();
        let read = json!({"file_path": "staleness.txt"});
        read_file(tmp.path(), &read, &c, &fs(), 1_000)
            .await
            .unwrap();
        write_file_in(&scope, &args, Some(&c), &fs()).await.unwrap();
    }

    // ── List ─────────────────────────────────────────────────────

    #[tokio::test]
    async fn list_files_basic() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.txt"), "").unwrap();
        std::fs::write(tmp.path().join("b.txt"), "").unwrap();
        std::fs::create_dir(tmp.path().join("subdir")).unwrap();

        let args = json!({"directory": "."});
        let result = list_files(tmp.path(), &args, 200, &LocalFileSystem::new())
            .await
            .unwrap();
        assert!(result.contains("a.txt"));
        assert!(result.contains("b.txt"));
        assert!(result.contains("subdir"));
    }

    #[tokio::test]
    async fn list_files_capped() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..20 {
            std::fs::write(tmp.path().join(format!("file_{i}.txt")), "").unwrap();
        }

        let args = json!({"file_path": "."});
        let result = list_files(tmp.path(), &args, 5, &LocalFileSystem::new())
            .await
            .unwrap();
        assert!(result.contains("CAPPED"), "expected cap message: {result}");
    }

    // ── #1094: List output must self-identify the directory ──────────

    /// Regression for #1094: every output must begin with a
    /// `Listing: <path>` header so parallel `List` calls can be
    /// attributed back to their requests. Pre-#1094 the output was
    /// just bare basenames with no parent context.
    #[tokio::test]
    async fn list_files_includes_directory_header() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.txt"), "").unwrap();

        let args = json!({"directory": "."});
        let result = list_files(tmp.path(), &args, 200, &LocalFileSystem::new())
            .await
            .unwrap();
        let first_line = result.lines().next().unwrap();
        assert!(
            first_line.starts_with("Listing: "),
            "first line must be a `Listing: ...` header, got: {first_line:?}"
        );
        assert!(
            first_line.contains("(1 entries)"),
            "header must include entry count, got: {first_line:?}"
        );
    }

    /// The empty-directory case is the most ambiguous one for parallel
    /// calls (pre-#1094 it returned just `(empty directory)` with no
    /// indication of WHICH directory). The header must still appear.
    #[tokio::test]
    async fn list_files_empty_directory_still_has_header() {
        let tmp = tempfile::tempdir().unwrap();
        let empty = tmp.path().join("empty_subdir");
        std::fs::create_dir(&empty).unwrap();

        let args = json!({"file_path": "empty_subdir"});
        let result = list_files(tmp.path(), &args, 200, &LocalFileSystem::new())
            .await
            .unwrap();
        let mut lines = result.lines();
        let header = lines.next().unwrap();
        assert!(
            header.starts_with("Listing: ") && header.contains("empty_subdir"),
            "empty-dir header must name the directory, got: {header:?}"
        );
        assert_eq!(lines.next(), Some("(empty directory)"));
        // No entry count for empty case (would be redundant with
        // "(empty directory)" on the next line).
        assert!(
            !header.contains("entries"),
            "empty header should omit count, got: {header:?}"
        );
    }

    /// Entries must be sorted: directories first, then files,
    /// alphabetical within each group. Pre-#1094 the order was
    /// whatever `read_dir` returned, which differs across
    /// filesystems and made the output unstable across machines.
    #[tokio::test]
    async fn list_files_sorts_dirs_first_then_alphabetical() {
        let tmp = tempfile::tempdir().unwrap();
        // Create in deliberately-scrambled order to make sure we're
        // not just getting lucky with insertion order.
        std::fs::write(tmp.path().join("zzz.txt"), "").unwrap();
        std::fs::create_dir(tmp.path().join("yankee")).unwrap();
        std::fs::write(tmp.path().join("aaa.txt"), "").unwrap();
        std::fs::create_dir(tmp.path().join("alpha")).unwrap();

        let args = json!({"directory": "."});
        let result = list_files(tmp.path(), &args, 200, &LocalFileSystem::new())
            .await
            .unwrap();
        let body: Vec<&str> = result.lines().skip(1).collect();
        assert_eq!(
            body,
            vec!["d alpha", "d yankee", "  aaa.txt", "  zzz.txt"],
            "entries must be sorted dirs-first then alphabetical: {result}"
        );
    }

    /// The capped-output path must also carry the header, otherwise
    /// the model loses attribution exactly when the output is most
    /// confusing (long lists are the ones that get truncated).
    #[tokio::test]
    async fn list_files_capped_output_carries_header() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..20 {
            std::fs::write(tmp.path().join(format!("file_{i:02}.txt")), "").unwrap();
        }

        let args = json!({"file_path": "."});
        let result = list_files(tmp.path(), &args, 5, &LocalFileSystem::new())
            .await
            .unwrap();
        let first_line = result.lines().next().unwrap();
        assert!(
            first_line.starts_with("Listing: "),
            "capped output must still start with header: {first_line:?}"
        );
        assert!(
            result.contains("CAPPED"),
            "capped output must still include cap message: {result}"
        );
    }

    // ========================================================================
    // #1281: symlink-mutation guards
    //
    // The unit tests in koda_sandbox::fs::policy already cover the verifier
    // in isolation. These integration tests prove the wiring — that
    // write_file / edit_file actually call the verifier and
    // refuse to mutate when an attacker plants an escaping symlink under
    // the project root. Each test asserts BOTH that the tool errors AND
    // that the file the symlink points to is unchanged.
    //
    // Why /etc/hosts as the canonical outside target?
    //   `allowed_mutation_roots` includes /tmp, /var/tmp, AND
    //   std::env::temp_dir() (e.g. /var/folders/.../T on macOS). So a
    //   symlink from one tempdir to another tempdir is correctly
    //   considered safe by the verifier. To exercise the escape path we
    //   need a target outside *every* allowed root. /etc exists on
    //   every Unix CI and is read-only for non-root users — so even if
    //   the verifier had a bug, the tool couldn't actually clobber it.
    // ========================================================================

    /// Path used as the canonical "outside every allowed root" target.
    /// /etc/hosts exists on every Unix host and is outside all tempdirs.
    #[cfg(unix)]
    const OUTSIDE_TARGET: &str = "/etc/hosts";

    /// Skip a test if /etc/hosts somehow doesn't exist (very stripped
    /// container?) so we don't false-fail in exotic environments.
    #[cfg(unix)]
    fn outside_or_skip() -> Option<std::path::PathBuf> {
        let p = std::path::PathBuf::from(OUTSIDE_TARGET);
        if p.exists() { Some(p) } else { None }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn write_file_refuses_symlink_escaping_project_root() {
        let Some(outside_file) = outside_or_skip() else {
            return;
        };
        let original = std::fs::read(&outside_file).unwrap();

        let project = tempfile::tempdir().unwrap();
        let link = project.path().join("sneaky.txt");
        std::os::unix::fs::symlink(&outside_file, &link).unwrap();

        let fs = koda_sandbox::fs::LocalFileSystem::new();
        let args = json!({
            "file_path": link.to_str().unwrap(),
            "content": "clobber",
            "overwrite": true,
        });
        let err = write_file(project.path(), &args, &fs)
            .await
            .expect_err("write through escaping symlink must fail");
        let msg = err.to_string();
        assert!(
            msg.contains("symlink") || msg.contains("outside"),
            "error should mention symlink/outside: {msg}"
        );
        // Critical: the file the link pointed to is byte-identical.
        assert_eq!(
            std::fs::read(&outside_file).unwrap(),
            original,
            "the verifier must reject BEFORE any byte touches the outside file"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn write_file_refuses_symlinked_parent_dir_escaping_project_root() {
        // <project>/escape -> /etc, then write to <project>/escape/koda-attack.txt
        // should be refused because the parent canonicalizes outside the
        // project AND outside every allowed tempdir.
        let Some(_) = outside_or_skip() else { return };
        let outside_dir = std::path::PathBuf::from("/etc");
        if !outside_dir.is_dir() {
            return;
        }

        let project = tempfile::tempdir().unwrap();
        let escape = project.path().join("escape");
        std::os::unix::fs::symlink(&outside_dir, &escape).unwrap();

        let target = escape.join("koda-attack.txt");
        let fs = koda_sandbox::fs::LocalFileSystem::new();
        let args = json!({
            "file_path": target.to_str().unwrap(),
            "content": "clobber",
        });
        let err = write_file(project.path(), &args, &fs)
            .await
            .expect_err("write through escaping parent symlink must fail");
        let msg = err.to_string();
        assert!(
            msg.contains("escape") || msg.contains("outside") || msg.contains("symlink"),
            "error should explain the escape: {msg}"
        );
        assert!(
            !outside_dir.join("koda-attack.txt").exists(),
            "outside dir must remain untouched"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn edit_file_refuses_symlink_escaping_project_root() {
        let Some(outside_file) = outside_or_skip() else {
            return;
        };
        let original = std::fs::read(&outside_file).unwrap();

        let project = tempfile::tempdir().unwrap();
        let link = project.path().join("alias.txt");
        std::os::unix::fs::symlink(&outside_file, &link).unwrap();

        let cache = cache();
        let fs = koda_sandbox::fs::LocalFileSystem::new();
        // Use a needle that's almost certainly not in /etc/hosts so even
        // if the verifier failed open, the edit would no-op rather than
        // mutate. Defense in depth.
        let args = json!({
            "file_path": link.to_str().unwrap(),
            "old_str": "KODA_ATTACK_NEEDLE_XYZ", "new_str": "PWNED",
        });
        let err = edit_file(project.path(), &args, &cache, &fs)
            .await
            .expect_err("edit through escaping symlink must fail");
        let msg = err.to_string();
        assert!(
            msg.contains("symlink") || msg.contains("outside"),
            "error should mention symlink/outside: {msg}"
        );
        assert_eq!(std::fs::read(&outside_file).unwrap(), original);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn write_file_allows_in_project_symlink() {
        // Counter-example: a symlink whose target is INSIDE the
        // project root must keep working. Lots of repos use
        // `examples/latest -> v3/` patterns; we don't want this PR to
        // regress them.
        let project = tempfile::tempdir().unwrap();
        let real_dir = project.path().join("v3");
        std::fs::create_dir(&real_dir).unwrap();
        let real_file = real_dir.join("config.toml");
        std::fs::write(&real_file, b"old").unwrap();

        let alias_dir = project.path().join("latest");
        std::os::unix::fs::symlink(&real_dir, &alias_dir).unwrap();
        let via_link = alias_dir.join("config.toml");

        let fs = koda_sandbox::fs::LocalFileSystem::new();
        let args = json!({
            "file_path": via_link.to_str().unwrap(),
            "content": "new",
            "overwrite": true,
        });
        write_file(project.path(), &args, &fs)
            .await
            .expect("in-project symlink write must succeed");
        assert_eq!(std::fs::read(&real_file).unwrap(), b"new");

        // A linked file: what it links to changes, and it stays a link.
        let link = project.path().join("link.toml");
        std::os::unix::fs::symlink("v3/config.toml", &link).unwrap();
        let args = json!({"file_path": "link.toml", "old_str": "new", "new_str": "edited"});
        edit_file(project.path(), &args, &cache(), &fs)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&real_file).unwrap(), b"edited");
        let args = json!({"file_path": "link.toml", "content": "written", "overwrite": true});
        write_file(project.path(), &args, &fs).await.unwrap();
        assert_eq!(std::fs::read(&real_file).unwrap(), b"written");
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    }

    // =========================================================
    // Tool trait invariants (#1265 item 5, PR-4/N).
    //
    // These tests live alongside the structs they exercise so any
    // future contributor adding a file-op tool sees the contract
    // they need to maintain. They cover two classes of bug the
    // trait migration is *supposed* to make impossible:
    //
    //   1. `name()` and `definition().name` drift apart — breaks
    //      registry lookup.
    //   2. `classify()` returns the wrong tier — breaks approval
    //      gating (this is what the duplicated `is_mutating_tool`
    //      lists allowed pre-PR).
    // =========================================================

    /// All five file-op trait impls plus their expected metadata.
    /// Centralized so the assertions below stay table-driven.
    fn cohort() -> Vec<(&'static str, Box<dyn crate::tools::Tool>, ToolEffect)> {
        vec![
            ("Read", Box::new(ReadTool), ToolEffect::ReadOnly),
            ("Write", Box::new(WriteTool), ToolEffect::LocalMutation),
            ("Edit", Box::new(EditTool), ToolEffect::LocalMutation),
            ("List", Box::new(ListTool), ToolEffect::ReadOnly),
        ]
    }

    #[test]
    fn name_matches_definition_for_every_file_op() {
        // Registry lookup is keyed by `name()` and the LLM sees
        // `definition().name`. Drift = silent dispatch failure.
        for (expected, tool, _) in cohort() {
            assert_eq!(tool.name(), expected);
            assert_eq!(tool.definition().name, expected);
        }
    }

    #[test]
    fn classify_matches_pre_migration_tiers() {
        // Locks the classification each tool was assigned by the
        // pre-#1265 `tools::classify_tool` arms. Any change here
        // is a behavior change — must be intentional.
        for (name, tool, expected) in cohort() {
            assert_eq!(
                tool.classify(&serde_json::json!({})),
                expected,
                "{name} classified incorrectly",
            );
        }
    }

    #[tokio::test]
    async fn trait_dispatch_executes_read() {
        // End-to-end proof that a migrated tool's full code path
        // (definition + classification + execution) works through
        // the trait. Mirrors `dyn_dispatch_executes_correct_tool`
        // from PR-3's seam tests but on a *real* tool.
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("x.txt");
        std::fs::write(&f, "hi").unwrap();

        let cache = cache();
        let fs = fs();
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
        let tool: Box<dyn Tool> = Box::new(ReadTool);
        let result = tool
            .execute(&ctx, &serde_json::json!({"file_path": "x.txt"}))
            .await;
        assert!(result.success, "trait dispatch failed: {}", result.output);
        assert!(result.output.contains("hi"));
    }

    #[tokio::test]
    async fn trait_dispatch_executes_write_and_writes_file() {
        // Verifies `WriteTool::execute` actually mutates the FS —
        // not just "returns success". The bug class this catches is
        // a trait impl that delegates to the wrong free function.
        let tmp = tempfile::tempdir().unwrap();
        let cache = cache();
        let fs = fs();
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
        let tool: Box<dyn Tool> = Box::new(WriteTool);
        let result = tool
            .execute(
                &ctx,
                &serde_json::json!({"file_path": "new.txt", "content": "abc"}),
            )
            .await;
        assert!(result.success, "{}", result.output);
        assert_eq!(std::fs::read(tmp.path().join("new.txt")).unwrap(), b"abc");
    }

    #[tokio::test]
    async fn trait_dispatch_error_path_returns_failure_result() {
        // Errors from the underlying free function must land as
        // `success: false` (the contract `wrap_result` enforces).
        let tmp = tempfile::tempdir().unwrap();
        let cache = cache();
        let fs = fs();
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
        let tool: Box<dyn Tool> = Box::new(ReadTool);
        let result = tool
            .execute(&ctx, &serde_json::json!({"file_path": "does-not-exist"}))
            .await;
        assert!(!result.success);
        assert!(
            result.output.starts_with("Error:"),
            "error output should be prefixed: {}",
            result.output
        );
    }

    #[test]
    fn an_edit_keeps_windows_line_endings() {
        for (content, old, new, expected) in [
            (
                "one\r\ntwo\r\nthree\r\n",
                "one\ntwo",
                "ONE\nTWO",
                "ONE\r\nTWO\r\nthree\r\n",
            ),
            // With the last line's ending, and with more lines than before.
            (
                "one\r\ntwo\r\nthree\r\n",
                "one\ntwo\n",
                "1\n2\n3\n",
                "1\r\n2\r\n3\r\nthree\r\n",
            ),
            // A `\r\n` the model wrote itself isn't doubled.
            ("one\r\ntwo\r\n", "one\ntwo", "ONE\r\nTWO", "ONE\r\nTWO\r\n"),
            // The last line has no ending; those before it tell.
            ("one\r\ntwo  ", "two\t", "2\n3", "one\r\n2\r\n3"),
        ] {
            let (edited, _) = apply_edit(content, old, new, false, "a.txt").unwrap();
            assert_eq!(edited, expected, "{content:?} {old:?}");
        }
    }

    #[test]
    fn replace_all_follows_each_matched_line_ending() {
        let (edited, _) = apply_edit("xx\r\nx\nx\r\nx", "x", "a\nb", true, "a.txt").unwrap();
        assert_eq!(edited, "a\r\nba\r\nb\r\na\nb\na\r\nb\r\na\r\nb");
    }

    #[test]
    fn an_edit_leaves_other_line_endings_as_they_are() {
        for (content, old, new, expected) in [
            // Matched without trailing spaces, in a file with `\n`.
            ("one  \ntwo\n", "one\ntwo", "ONE\nTWO", "ONE\nTWO\n"),
            // Lines with `\n` in a file that also has `\r\n`.
            (
                "one  \ntwo\nthree\r\n",
                "one\ntwo",
                "ONE\nTWO",
                "ONE\nTWO\nthree\r\n",
            ),
            // Exact matches follow the edited line, including partial matches.
            ("one\r\ntwo\r\n", "one", "1\n2", "1\r\n2\r\ntwo\r\n"),
            ("one\r\n", "n", "1\r\n2", "o1\r\n2e\r\n"),
            ("one\ntwo\n", "one", "1\n2", "1\n2\ntwo\n"),
        ] {
            let (edited, _) = apply_edit(content, old, new, false, "a.txt").unwrap();
            assert_eq!(edited, expected, "{content:?} {old:?}");
        }
    }
}
