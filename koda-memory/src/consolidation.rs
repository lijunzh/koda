//! Consolidation, the second phase of the background memory pipeline: the
//! folder that holds generated memory, what Koda puts in it, and what an
//! agent's result must look like before it replaces the summary. Codex's
//! memories v2 is the model (`codex-rs/memories/write`: `storage.rs`,
//! `workspace.rs`, `workspace_lock.rs` and `consolidation_v2.md`), with
//! "session" where Codex says "rollout" or "thread".
//!
//! **The folder** is `<config>/memories_v2`, Codex's name for its second
//! generation's folder, beside `<config>/memories`, where Koda's hand
//! notes live and the notes loader reads. Nothing here is under that
//! folder, so no generated file is ever loaded as a note, and the agent
//! that consolidates, which sees this folder alone, can't reach a note.
//!
//! ```text
//! <config>/memories_v2.lock        held while a consolidation works
//! <config>/memories_v2/
//!   memory_summary.md              the summary: what a later change gives
//!                                  new sessions
//!   session_summaries/<stem>.md    one per session chosen, from the store
//!   .git/                          the baseline ([`crate::baseline`])
//!   workspace_diff.md              while an agent runs: what changed
//!   memory_summary.draft.md        while an agent runs: its result
//! ```
//!
//! **What Koda writes.** Each chosen session's summary is one file
//! ([`sync_summaries`]), named by when the session was made, four
//! characters of its id and its slug, under a header with its id, when it
//! was updated and the folder it ran in. Files of sessions no longer
//! chosen are removed. Every file is published by the notes writer's
//! own step ([`crate::update`]): written whole to a temporary name,
//! flushed and renamed. That writer's lock, a file beside each file it
//! writes, isn't taken: [`WorkspaceLock`] already holds every writer of
//! this folder out, and a lock file per summary would be content of the
//! folder, in its diff and its baseline.
//!
//! **What the agent writes.** Not the summary: a draft beside it
//! ([`DRAFT_FILE`]). Koda checks the draft ([`validate_summary`]) and only
//! then renames it over the summary ([`publish_draft`]). So a run that
//! fails, is stopped, or is cut short by a crash leaves the summary as it
//! was; Codex's agent edits the summary in place. Symbolic links in the
//! folder are removed before and after a run, and one found after it
//! fails the run, as in Codex.
//!
//! Nothing here calls a model, runs git or reads the store: the host does
//! (`koda-server`'s `host/consolidation.rs`).
//!
//! The prompt is Koda's own text for the rules of Codex's
//! `consolidation_v2.md`, and the checks follow its `workspace.rs` (both
//! at 065e18b040, Apache-2.0; see NOTICE).

use std::collections::HashSet;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

use crate::baseline::BaselineDiff;

/// The folder's name in Koda's config folder: Codex's.
pub const ROOT_DIR: &str = "memories_v2";

/// The summary: Codex's name.
pub const SUMMARY_FILE: &str = "memory_summary.md";

/// The consolidation agent's result, until it is checked.
pub const DRAFT_FILE: &str = "memory_summary.draft.md";

/// The folder of per-session files: Codex's `rollout_summaries`.
pub const SUMMARIES_DIR: &str = "session_summaries";

/// What changed since the last consolidation, for the agent: Codex's
/// `phase2_workspace_diff.md`.
pub const DIFF_FILE: &str = "workspace_diff.md";

/// A summary is under this many bytes: Codex's.
pub const MAX_SUMMARY_BYTES: usize = 10_000;

/// The line a summary starts with: the summary format's version, Codex's.
pub const SUMMARY_FIRST_LINE: &str = "v1";

/// The headings a summary has: Codex's.
pub const SUMMARY_HEADINGS: [&str; 4] = [
    "## User Profile",
    "## User preferences",
    "## General Tips",
    "## What's in Memory",
];

/// The most of a diff put in [`DIFF_FILE`]: Codex's 4 MiB.
const MAX_DIFF_BYTES: usize = 4 * 1024 * 1024;

const PROMPT: &str = include_str!("consolidation/prompt.md");

/// What the consolidation agent is, as its system prompt: its task comes
/// as its one user message ([`prompt`]), as Codex gives it.
pub const AGENT_PROMPT: &str = "You are Koda's memory consolidation agent. You work alone, \
    in one folder of files, with no user to ask. Do what the message asks, using only the \
    file tools you have, and stop when it is done.";

/// The folder of generated memory in the config folder `config_dir`.
pub fn memory_root(config_dir: &Path) -> PathBuf {
    config_dir.join(ROOT_DIR)
}

/// The folder held by one consolidation at a time, across processes:
/// Codex's workspace lock. An OS lock on a file beside the folder, not in
/// it, so nothing that replaces the folder's contents replaces the lock.
/// Released when dropped.
#[derive(Debug)]
pub struct WorkspaceLock {
    _file: File,
}

impl WorkspaceLock {
    /// Where the lock of the folder `root` is.
    pub fn path(root: &Path) -> PathBuf {
        root.with_extension("lock")
    }

    /// Take the lock without waiting. An error of kind `WouldBlock` means
    /// another consolidation has the folder.
    pub fn try_acquire(root: &Path) -> std::io::Result<Self> {
        if let Some(parent) = root.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(Self::path(root))?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "the memory folder is held by another consolidation",
            )),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }
}

/// One session's summary, as its file is made from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummarySource {
    /// The session.
    pub session_id: String,
    /// When the session was made, in Unix seconds: its file is named by
    /// it, so the name stays when the session is used again.
    pub created_at: i64,
    /// The session's updated time the summary was made from.
    pub updated_at: i64,
    /// The folder the session ran in, when recorded.
    pub cwd: Option<String>,
    /// The summary's slug, already safe as part of a file name.
    pub slug: Option<String>,
    /// The summary.
    pub summary: String,
}

/// `seconds` since the Unix epoch as its UTC date and time.
fn utc(seconds: i64) -> (i64, u8, u8, u8, u8, u8) {
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    // Civil date from a day count (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u8;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        year,
        month,
        day,
        (of_day / 3_600) as u8,
        (of_day % 3_600 / 60) as u8,
        (of_day % 60) as u8,
    )
}

/// The name of a session's summary file, without `.md`, as Codex names
/// its own: `<when>-<four characters>[-<slug>]`. `<when>` is when the
/// session was made (Codex reads it from a thread's id, which Koda's ids
/// don't hold), and the four characters come from the session's id.
pub fn summary_file_stem(source: &SummarySource) -> String {
    const ALPHABET: &[u8; 62] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    const SPACE: u32 = 62 * 62 * 62 * 62;
    let (year, month, day, hour, minute, second) = utc(source.created_at);
    let mut seed = source.session_id.bytes().fold(0u32, |seed, byte| {
        seed.wrapping_mul(31).wrapping_add(u32::from(byte))
    }) % SPACE;
    let mut hash = [b'0'; 4];
    for slot in hash.iter_mut().rev() {
        *slot = ALPHABET[(seed % 62) as usize];
        seed /= 62;
    }
    let hash = String::from_utf8_lossy(&hash);
    let stem = format!("{year:04}-{month:02}-{day:02}T{hour:02}-{minute:02}-{second:02}-{hash}");
    // Safe already when the store's; made safe again here, since this is
    // where it becomes part of a path.
    let slug: String = source
        .slug
        .as_deref()
        .unwrap_or_default()
        .chars()
        .take(60)
        .map(|c| match c {
            'a'..='z' | '0'..='9' | '-' | '_' => c,
            'A'..='Z' => c.to_ascii_lowercase(),
            _ => '_',
        })
        .collect();
    match slug.trim_matches(['-', '_']) {
        "" => stem,
        slug => format!("{stem}-{slug}"),
    }
}

/// What a session's summary file holds: Codex's header with the fields
/// Koda has (no rollout path, no git branch), then the summary.
fn summary_file_text(source: &SummarySource) -> String {
    let (year, month, day, hour, minute, second) = utc(source.updated_at);
    // One line each, whatever a folder's name holds.
    let line = |text: &str| -> String {
        text.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect()
    };
    format!(
        "session_id: {}\nupdated_at: {year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z\ncwd: {}\n\n{}\n",
        line(&source.session_id),
        line(source.cwd.as_deref().unwrap_or("unknown")),
        source.summary.trim_end()
    )
}

/// Write `text` to `path` whole, as the notes writer publishes
/// ([`crate::update`]): to a temporary name beside it, flushed, then
/// renamed over it, so a crash leaves the old file or the new one.
fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    let temp = crate::update::sibling(path, "tmp");
    let written = crate::update::publish(path, &temp, text, None);
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

fn remove_if_there(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Make the folder ready for a consolidation: it and its folder of
/// summaries exist, it isn't itself a symbolic link, no symbolic link is
/// left in it, and nothing an earlier run left behind (its diff, its
/// draft, a temporary file) is there to be taken for memory.
pub fn prepare(root: &Path) -> Result<()> {
    if std::fs::symlink_metadata(root).is_err() {
        std::fs::create_dir_all(root)
            .with_context(|| format!("couldn't make the memory folder {}", root.display()))?;
        // The owner's alone, like the store its summaries come from.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    ensure!(
        !std::fs::symlink_metadata(root)?.file_type().is_symlink(),
        "the memory folder {} is a symbolic link",
        root.display()
    );
    remove_symlinks(root)?;
    std::fs::create_dir_all(root.join(SUMMARIES_DIR))?;
    remove_run_files(root)?;
    Ok(())
}

/// Remove what a run leaves beside the memory: the diff, the draft, and
/// a temporary file a crash left. They are not memory, so they are gone
/// before the folder is compared with its baseline and before it becomes
/// the baseline.
pub fn remove_run_files(root: &Path) -> Result<()> {
    for name in [DIFF_FILE, DRAFT_FILE] {
        remove_if_there(&root.join(name))?;
    }
    for folder in [root.to_path_buf(), root.join(SUMMARIES_DIR)] {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_some_and(|kind| kind == "tmp") {
                remove_if_there(&path)?;
            }
        }
    }
    Ok(())
}

/// Remove every symbolic link in the folder, the baseline's own folder
/// apart, and say how many there were: Codex's rule. A link could take a
/// reader, or the baseline, out of the folder.
pub fn remove_symlinks(root: &Path) -> std::io::Result<usize> {
    let mut folders = vec![root.to_path_buf()];
    let mut removed = 0;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                std::fs::remove_file(entry.path())?;
                tracing::warn!("removed the symbolic link {}", entry.path().display());
                removed += 1;
            } else if kind.is_dir() && entry.file_name() != ".git" {
                folders.push(entry.path());
            }
        }
    }
    Ok(removed)
}

/// Bring the folder of per-session files in line with `sources`: a file
/// for each, rewritten only when its text differs, and no other `.md`
/// file. Returns the files' names, in `sources`' order.
pub fn sync_summaries(root: &Path, sources: &[SummarySource]) -> Result<Vec<String>> {
    let folder = root.join(SUMMARIES_DIR);
    std::fs::create_dir_all(&folder)?;
    let names: Vec<String> = sources
        .iter()
        .map(|source| format!("{}.md", summary_file_stem(source)))
        .collect();
    let keep: HashSet<&str> = names.iter().map(String::as_str).collect();
    for entry in std::fs::read_dir(&folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".md") && !keep.contains(name.as_ref()) {
            remove_if_there(&entry.path())?;
        }
    }
    for (source, name) in sources.iter().zip(&names) {
        let path = folder.join(name);
        let text = summary_file_text(source);
        if std::fs::read_to_string(&path).is_ok_and(|current| current == text) {
            continue;
        }
        write_whole(&path, &text).with_context(|| format!("couldn't write {}", path.display()))?;
    }
    Ok(names)
}

/// Whether `summary` is a summary as Codex's v2 requires one: its first
/// line is `v1`, it is under [`MAX_SUMMARY_BYTES`], and it has each of
/// [`SUMMARY_HEADINGS`] on a line of its own.
pub fn is_valid_summary(summary: &str) -> bool {
    why_invalid(summary).is_none()
}

/// Why `summary` isn't valid, if it isn't.
fn why_invalid(summary: &str) -> Option<String> {
    if summary.lines().next() != Some(SUMMARY_FIRST_LINE) {
        return Some(format!("its first line isn't `{SUMMARY_FIRST_LINE}`"));
    }
    if summary.len() >= MAX_SUMMARY_BYTES {
        return Some(format!(
            "it is {} bytes, and must be under {MAX_SUMMARY_BYTES}",
            summary.len()
        ));
    }
    let missing = SUMMARY_HEADINGS
        .iter()
        .find(|heading| !summary.lines().any(|line| line.trim() == **heading))?;
    Some(format!("it has no `{missing}` heading"))
}

/// Check the file `name` in the folder as a summary, and return its
/// text. An error says what is wrong with it; a missing file is one.
pub fn validate_summary(root: &Path, name: &str) -> Result<String> {
    let path = root.join(name);
    ensure!(
        !std::fs::symlink_metadata(&path)
            .with_context(|| format!("no {name}"))?
            .file_type()
            .is_symlink(),
        "{name} is a symbolic link"
    );
    let summary =
        std::fs::read_to_string(&path).with_context(|| format!("couldn't read {name}"))?;
    if let Some(why) = why_invalid(&summary) {
        bail!("{name} is not a valid memory summary: {why}");
    }
    Ok(summary)
}

/// Whether the agent left a draft.
pub fn has_draft(root: &Path) -> bool {
    std::fs::symlink_metadata(root.join(DRAFT_FILE)).is_ok()
}

/// Put the draft, which the caller has checked, in the summary's place:
/// one rename, so the summary is the old one or the new one whole.
pub fn publish_draft(root: &Path) -> Result<()> {
    let draft = validate_summary(root, DRAFT_FILE)?;
    write_whole(&root.join(SUMMARY_FILE), &draft)
        .with_context(|| format!("couldn't write {SUMMARY_FILE}"))?;
    remove_if_there(&root.join(DRAFT_FILE))?;
    Ok(())
}

/// Write [`DIFF_FILE`] from `diff`: the files that changed, then the
/// diff, cut at 4 MiB, as Codex writes its own.
pub fn write_diff_file(root: &Path, diff: &BaselineDiff) -> Result<()> {
    let mut text = String::from(
        "# Memory Folder Diff\n\nWritten by Koda before memory consolidation: what changed in \
         this folder since the last one. Read it first. It can't be edited.\n\n## Status\n",
    );
    if diff.changes.is_empty() {
        text.push_str("- none\n");
    } else {
        for change in &diff.changes {
            text.push_str(&format!("- {} {}\n", change.status, change.path));
        }
        text.push_str("\n## Diff\n\n```diff\n");
        if diff.unified_diff.len() <= MAX_DIFF_BYTES {
            text.push_str(&diff.unified_diff);
            if !diff.unified_diff.ends_with('\n') {
                text.push('\n');
            }
        } else {
            let end = diff.unified_diff.floor_char_boundary(MAX_DIFF_BYTES);
            text.push_str(&diff.unified_diff[..end]);
            text.push_str(&format!("\n\n[diff cut at {MAX_DIFF_BYTES} bytes]\n"));
        }
        text.push_str("```\n");
    }
    write_whole(&root.join(DIFF_FILE), &text).with_context(|| format!("couldn't write {DIFF_FILE}"))
}

/// The consolidation agent's task, for the memory folder `root`.
pub fn prompt(root: &Path) -> String {
    PROMPT
        .replace("{{ memory_root }}", &root.display().to_string())
        .replace("{{ diff_file }}", DIFF_FILE)
        .replace("{{ summary_file }}", SUMMARY_FILE)
        .replace("{{ summaries_dir }}", SUMMARIES_DIR)
        .replace("{{ draft_file }}", DRAFT_FILE)
}

#[cfg(test)]
mod tests;
