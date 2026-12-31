//! Memory: the instruction files people write for Koda.
//!
//! Split out of `koda-core` in 0.7.1, which re-exports this crate as
//! `koda_core::memory`. This crate follows koda-cli's version, and its Rust
//! API makes no semver promise of its own: it is published for
//! `cargo install koda-cli`, not as a library to build on.
//!
//! [`load`] returns a [`Memory`]: the instruction files' Markdown, sent at
//! the start of the first user message. Instructions outrank Koda's
//! built-in guidance.
//!
//! **Instruction files** (written by people, read in this order, Codex's
//! rules with Claude Code's file as the fallback):
//!   1. Global: `<config>/AGENTS.override.md`, else `<config>/AGENTS.md`.
//!   2. Project: every folder from the git root down to the project root,
//!      root first. In each folder the first of `AGENTS.override.md`,
//!      `AGENTS.md` and `CLAUDE.md`. So a folder with both `AGENTS.md` and
//!      `CLAUDE.md` gives one file, which the eval harness relies on: it
//!      writes the same text under both names.
//!
//! `<config>` is Koda's folder: the `*_in` functions take it, and a server
//! passes its own (the folder it keeps its config file and database in), as
//! Codex reads `AGENTS.md` from its `codex_home`. The rest read
//! [`koda_config::config_dir`], `~/.config/koda` unless `XDG_CONFIG_HOME`
//! moves it.
//!
//! Koda keeps no notes of its own: like Codex, it gives the model no tool
//! to save them. **Memory from past threads** is generated instead by a
//! background pipeline after Codex's memories v2. Its first phase is here
//! as text handling only: [`extraction`] chooses what of a thread a model
//! is given and reads its summary back, and [`redact`] takes secrets out
//! on the way in and out. The host runs it; nothing here writes a file
//! yet.

pub mod extraction;
pub mod redact;

use anyhow::Result;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// Instruction files in a folder, in priority order: the first one found
/// is the folder's.
const INSTRUCTION_FILES: &[&str] = &["AGENTS.override.md", "AGENTS.md", "CLAUDE.md"];

/// Global instruction files in the config directory, in priority order.
const GLOBAL_INSTRUCTION_FILES: &[&str] = &["AGENTS.override.md", "AGENTS.md"];

/// Per-file memoization for [`load`] (#1232 §3b).
///
/// Pre-fix, every sub-agent dispatch called `memory::load(project_root)`
/// and re-read `CLAUDE.md` from disk. The bug-review
/// thread that opened #1232 logged `Loaded project memory from
/// CLAUDE.md (24200 bytes)` four times in a 200ms window for a
/// parallel-batch fan-out — 4× the disk I/O AND 4× the duplicate
/// log spam.
///
/// This cache memoizes by **resolved file path** with **(mtime, len)
/// invalidation**: if the file is unchanged since the last read we
/// return the cached content; if it was edited the next `load` call
/// detects the new mtime, re-reads, and updates the cache. No
/// explicit invalidation hook is needed because the filesystem
/// itself is the source of truth.
///
/// Why `(mtime, len)` not just `mtime`: HFS+ on macOS has
/// 1-second mtime resolution, so a same-second edit that doesn't
/// change file size COULD slip past an mtime-only check. Adding
/// `len` makes that pathological case still safe for the common
/// "someone added a line" pattern.
///
/// `len` is u64 so it matches `Metadata::len()` directly; no width
/// math, no surprises on >4GB memory files (humans should not have
/// >4GB memory files, but the type is free).
struct CachedEntry {
    mtime: SystemTime,
    len: u64,
    content: String,
}

/// Process-wide cache. `OnceLock<Mutex<HashMap>>` keeps init
/// trivially thread-safe without an external dependency. The cache
/// is unbounded but in practice only holds entries for paths the
/// current process has actually touched (typically 1-3 paths per
/// koda thread: the project's instruction files + the global one).
static MEMORY_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedEntry>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<PathBuf, CachedEntry>> {
    MEMORY_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Read `path` through the memoization cache (#1232 §3b).
///
/// Returns `(content, was_cache_hit)`. Caller decides what (if anything)
/// to log based on the second tuple element — the cache logs at
/// `debug!` only, leaving the existing `info!` "Loaded ..." line for
/// genuine refreshes (cache miss or mtime-changed) so noisy parallel
/// fan-out no longer spams the log.
///
/// What is opened is asked where it is before it is read: a link looked at by its
/// name could lead somewhere else by then.
fn read_through_cache(path: &Path) -> Result<(String, bool)> {
    use std::io::Read as _;
    // Looked at first: opening a pipe would wait for its other end.
    anyhow::ensure!(path.is_file(), "it is not a file");
    let mut file = std::fs::File::open(path)?;
    let canonical = match cfg!(any(target_os = "macos", target_os = "linux")) {
        true => koda_sandbox::descriptors::path_of(&file)?,
        false => path.canonicalize()?,
    };
    anyhow::ensure!(
        holds_instructions(&canonical),
        "it leads to {}",
        canonical.display()
    );
    let meta = file.metadata()?;
    let mtime = meta.modified()?;
    let len = meta.len();

    // Fast path: cache hit.
    //
    // We use `unwrap_or_else(|p| p.into_inner())` instead of `expect()`
    // so a panic in one test that happened to be holding this lock
    // doesn't cascade-fail every other memory test in the same process
    // with `PoisonError`. See #1333. In production this branch is
    // unreachable (no test-only code calls `panic!()` while holding the
    // cache mutex) so the change is a defensive no-op outside tests.
    {
        let map = cache().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = map.get(&canonical)
            && entry.mtime == mtime
            && entry.len == len
        {
            tracing::debug!(
                path = %canonical.display(),
                bytes = entry.content.len(),
                "memory cache hit"
            );
            return Ok((entry.content.clone(), true));
        }
    }

    // Slow path: read + insert. Done outside the lock so concurrent
    // readers of OTHER paths aren't blocked on disk I/O.
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let content = match String::from_utf8(bytes) {
        Ok(content) => content,
        // One stray byte mustn't cost the rest of the file, or the thread.
        Err(e) => {
            tracing::warn!(
                "{} isn't UTF-8; some of its characters are lost",
                path.display()
            );
            String::from_utf8_lossy(e.as_bytes()).into_owned()
        }
    };
    {
        let mut map = cache().lock().unwrap_or_else(|p| p.into_inner());
        map.insert(
            canonical,
            CachedEntry {
                mtime,
                len,
                content: content.clone(),
            },
        );
    }
    Ok((content, false))
}

/// Clear the in-process memory cache. **Test-only.**
///
/// Required by tests that need a guaranteed cold-cache starting
/// state. Production code never needs this — mtime
/// invalidation handles every legitimate edit path.
#[cfg(test)]
pub(crate) fn clear_cache_for_tests() {
    if let Some(m) = MEMORY_CACHE.get() {
        m.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }
}

/// Test-only serialization mutex for memory tests.
///
/// Why this exists (#1333):
///
/// `memory::tests::*` share a single process-wide [`MEMORY_CACHE`]. They mutate it via
/// [`clear_cache_for_tests`] and snapshot it via direct
/// `cache().lock()` calls. Under `cargo test` (parallel by default)
/// one test could clear the cache between another test's
/// `load()`+`cache().lock().get(...).expect(...)` sequence, panicking
/// **while holding the lock** and poisoning it for every subsequent
/// test in the process.
///
/// Acquire this lock at the top of every memory test that touches
/// the cache:
///
/// ```ignore
/// let _guard = MEMORY_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
/// clear_cache_for_tests();
/// // ... test body ...
/// ```
///
/// The `unwrap_or_else(|p| p.into_inner())` makes acquisition
/// poison-resilient — if a prior test panicked while holding it, the
/// next test still proceeds (so genuine bugs surface as their own
/// assertion failures, not as N cascading `PoisonError`s).
///
/// Mirrors `koda_test_utils::ENV_MUTEX` (the canonical pattern for
/// env-var test isolation).
#[cfg(test)]
pub(crate) static MEMORY_TEST_LOCK: Mutex<()> = Mutex::new(());

/// What a prompt carries for a project: its instruction files' texts joined
/// with blank lines, empty when there are none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Memory {
    /// The instruction files people write: the global one, then the
    /// project's from the git root down.
    pub instructions: String,
}

impl Memory {
    /// Whether there are no instructions.
    pub fn is_empty(&self) -> bool {
        self.instructions.is_empty()
    }
}

/// Load the instruction files for `project_root`.
///
/// **#1232 §3b**: memoized per resolved file path with `(mtime, len)`
/// invalidation, so parallel sub-agent fan-out reads each file once.
pub fn load(project_root: &Path) -> Result<Memory> {
    load_in(project_root, koda_config::config_dir().ok().as_deref())
}

/// [`load`] with an explicit config directory, `None` for none.
pub fn load_in(project_root: &Path, config: Option<&Path>) -> Result<Memory> {
    load_open(project_root, config, &|_| true)
}

/// [`load_in`] of those files that `open` says may be read.
pub fn load_open(
    project_root: &Path,
    config: Option<&Path>,
    open: &dyn Fn(&Path) -> bool,
) -> Result<Memory> {
    let read = |path: &Path, what: &str| -> Result<Option<String>> {
        let (content, was_hit) = match read_through_cache(path) {
            Ok(read) => read,
            Err(e) => {
                tracing::warn!("Couldn't read {what} from {}: {e:#}", path.display());
                return Ok(None);
            }
        };
        if content.trim().is_empty() {
            return Ok(None);
        }
        if !was_hit {
            tracing::info!(
                "Loaded {what} from {} ({} bytes)",
                path.display(),
                content.len()
            );
        }
        Ok(Some(content))
    };

    let mut instructions: Vec<String> = Vec::new();
    let files = instruction_files_in(project_root, config);
    for path in files.into_iter().filter(|path| open(path)) {
        instructions.extend(read(&path, "instructions")?);
    }
    Ok(Memory {
        instructions: instructions.join("\n\n"),
    })
}

/// The instruction files a prompt for `project_root` carries, in the order
/// it carries them: the global one, then the project's from the git root
/// down. Empty files are left out, as [`load`] leaves them out. Codex's
/// `instructionSources`.
pub fn instruction_sources(project_root: &Path) -> Vec<PathBuf> {
    instruction_sources_in(project_root, koda_config::config_dir().ok().as_deref())
}

/// [`instruction_sources`] with an explicit config directory, `None` for none.
pub fn instruction_sources_in(project_root: &Path, config: Option<&Path>) -> Vec<PathBuf> {
    instruction_files_in(project_root, config)
        .into_iter()
        .filter(|path| read_through_cache(path).is_ok_and(|(text, _)| !text.trim().is_empty()))
        .collect()
}

/// Every file a prompt for `project_root` carries, in the order it carries
/// them, with its length in characters: the instruction files. Empty or
/// unreadable files are left out, as [`load`] leaves them out.
pub fn loaded_files(project_root: &Path) -> Vec<(PathBuf, usize)> {
    loaded_files_in(project_root, koda_config::config_dir().ok().as_deref())
}

/// [`loaded_files`] with an explicit config directory, `None` for none.
pub fn loaded_files_in(project_root: &Path, config: Option<&Path>) -> Vec<(PathBuf, usize)> {
    instruction_files_in(project_root, config)
        .into_iter()
        .filter_map(|path| {
            let (text, _) = read_through_cache(&path).ok()?;
            let chars = text.trim().chars().count();
            (chars > 0).then_some((path, chars))
        })
        .collect()
}

/// The global instruction file, then the project's from the git root down.
fn instruction_files_in(project_root: &Path, config: Option<&Path>) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = config
        .and_then(global_instruction_file)
        .into_iter()
        .collect();
    let project_files = project_instruction_files(project_root);
    if project_files.is_empty() {
        // Debug, not info: memory reloads every turn.
        tracing::debug!("No project instruction file found");
    }
    files.extend(project_files);
    files
}

/// The global instruction file, if any: `AGENTS.override.md`, then
/// `AGENTS.md`.
fn global_instruction_file(config: &Path) -> Option<PathBuf> {
    first_existing(config, GLOBAL_INSTRUCTION_FILES)
}

/// One instruction file per folder from the git root down to
/// `project_root`, root first. Without a git root, `project_root` alone.
/// Codex reads the same span and never walks past the git root.
fn project_instruction_files(project_root: &Path) -> Vec<PathBuf> {
    let mut folders = vec![project_root.to_path_buf()];
    let mut cursor = project_root;
    while !cursor.join(".git").exists() {
        match cursor.parent() {
            Some(parent) => {
                folders.push(parent.to_path_buf());
                cursor = parent;
            }
            // No git root above: only the project root counts.
            None => {
                folders.truncate(1);
                break;
            }
        }
    }
    folders.reverse();
    folders
        .iter()
        .filter_map(|folder| folder_instruction_file(folder))
        .collect()
}

/// The instruction files of the folders below `project_root` down to the
/// one holding `path` (a file's folder, or a directory itself), root first:
/// each folder's first of `AGENTS.override.md`, `AGENTS.md` and `CLAUDE.md`, empty ones left out. As
/// Claude Code loads a subfolder's `CLAUDE.md` once a file there is read;
/// the project root's own file and those above it are in every prompt
/// already. `path` is relative to `project_root` or absolute; none for a
/// path outside the project. Each with its text.
pub fn nested_instruction_files(project_root: &Path, path: &Path) -> Vec<(PathBuf, String)> {
    let (Ok(root), Ok(target)) = (
        project_root.canonicalize(),
        project_root.join(path).canonicalize(),
    ) else {
        return Vec::new();
    };
    let folder = if target.is_dir() {
        target.as_path()
    } else {
        match target.parent() {
            Some(parent) => parent,
            None => return Vec::new(),
        }
    };
    let Ok(below) = folder.strip_prefix(&root) else {
        return Vec::new();
    };
    let mut current = root.clone();
    let mut files = Vec::new();
    for part in below.components() {
        current.push(part);
        let found = INSTRUCTION_FILES
            .iter()
            .map(|name| current.join(name))
            .find(|file| is_instruction_file(file));
        if let Some(file) = found
            && let Ok((text, _)) = read_through_cache(&file)
            && !text.trim().is_empty()
        {
            files.push((file, text));
        }
    }
    files
}

/// A folder's instruction file: the first of [`INSTRUCTION_FILES`].
fn folder_instruction_file(folder: &Path) -> Option<PathBuf> {
    first_existing(folder, INSTRUCTION_FILES)
}

fn first_existing(folder: &Path, names: &[&str]) -> Option<PathBuf> {
    names
        .iter()
        .map(|name| folder.join(name))
        .find(|path| is_instruction_file(path))
}

/// Whether `path` is a file to take instructions from, itself or where it leads.
fn is_instruction_file(path: &Path) -> bool {
    let real = path.canonicalize().ok().filter(|real| real.is_file());
    real.is_some_and(|real| {
        let holds = holds_instructions(&real);
        if !holds {
            say_once(path, &real);
        }
        holds
    })
}

/// Whether a file at `real` may be one of instructions. One that several projects
/// share can be anywhere, but not where Koda or another program keeps what is its
/// own: nobody writes instructions there. A Markdown file is one all the same, as
/// `~/.claude/CLAUDE.md` and Koda's own `AGENTS.md` are.
fn holds_instructions(real: &Path) -> bool {
    let markdown = real.extension().is_some_and(|kind| kind == "md");
    let own = || {
        koda_sandbox::is_koda_config(real)
            || koda_sandbox::is_credential_in(real, Path::new("/"))
            || real.components().any(|part| part.as_os_str() == ".codex")
    };
    !koda_sandbox::is_fully_denied(real) && (markdown || !own())
}

/// Log that `path` is left out, as it leads to `real`: once, as each turn looks.
fn say_once(path: &Path, real: &Path) {
    static SAID: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    let mut said = SAID.lock().unwrap_or_else(|p| p.into_inner());
    if said.insert(path.to_path_buf()) {
        tracing::warn!(
            "{} isn't read: it leads to {}",
            path.display(),
            real.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// A project in its own git repository, with a separate config dir.
    fn project() -> (TempDir, TempDir) {
        let root = TempDir::new().unwrap();
        std::fs::create_dir(root.path().join(".git")).unwrap();
        (root, TempDir::new().unwrap())
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn test_load_missing_memory_returns_empty() {
        let (root, config) = project();
        assert!(
            load_in(root.path(), Some(config.path()))
                .unwrap()
                .is_empty()
        );
    }

    /// The files listed are the ones `load_in` reads, in its order, with
    /// their lengths: a blank file is left out, and so is a `MEMORY.md`
    /// Koda used to keep notes in.
    #[test]
    fn loaded_files_are_the_files_load_reads() {
        let (root, config) = project();
        write(&config.path().join("AGENTS.md"), "  \n");
        write(&root.path().join("AGENTS.md"), "agents-rules\n");
        write(
            &config.path().join("memories").join("MEMORY.md"),
            "- an old note",
        );
        let files = loaded_files_in(root.path(), Some(config.path()));
        let memory = load_in(root.path(), Some(config.path())).unwrap();
        assert_eq!(
            files,
            [(root.path().join("AGENTS.md"), "agents-rules".len())],
            "{memory:?}"
        );
        assert_eq!(memory.instructions, "agents-rules\n");
    }

    /// A stray byte costs a character, and a file that can't be read costs
    /// itself: the thread starts with the rest.
    #[test]
    fn a_file_that_is_not_utf8_or_not_readable_stops_nothing() {
        let _guard = MEMORY_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let (root, config) = project();
        std::fs::create_dir_all(config.path().join("AGENTS.md")).unwrap();
        std::fs::write(root.path().join("CLAUDE.md"), b"Use the caf\xe9 rules.\n").unwrap();
        let memory = load_in(root.path(), Some(config.path())).unwrap();
        assert_eq!(memory.instructions, "Use the caf\u{fffd} rules.\n");
        assert_eq!(
            instruction_sources_in(root.path(), Some(config.path())),
            [root.path().join("CLAUDE.md")]
        );
    }

    #[test]
    fn agents_md_is_read_first_and_claude_md_is_the_fallback() {
        let (root, config) = project();
        write(&root.path().join("CLAUDE.md"), "claude-rules");
        let content = load_in(root.path(), Some(config.path()))
            .unwrap()
            .instructions;
        assert!(content.contains("claude-rules"));

        write(&root.path().join("AGENTS.md"), "agents-rules");
        let content = load_in(root.path(), Some(config.path()))
            .unwrap()
            .instructions;
        assert!(content.contains("agents-rules"));
        // One file per folder: the eval harness writes the same text under
        // both names, and the model must get it once.
        assert!(!content.contains("claude-rules"), "{content}");

        write(&root.path().join("AGENTS.override.md"), "override-rules");
        let content = load_in(root.path(), Some(config.path()))
            .unwrap()
            .instructions;
        assert_eq!(content, "override-rules");
    }

    /// A project `MEMORY.md` or a global `memory.md`, the names before
    /// `AGENTS.md`, is not an instruction file.
    #[test]
    fn the_old_memory_names_are_not_instruction_files() {
        let (root, config) = project();
        write(&root.path().join("MEMORY.md"), "old-project");
        write(&config.path().join("memory.md"), "old-global");
        let content = load_in(root.path(), Some(config.path()))
            .unwrap()
            .instructions;
        assert!(!content.contains("old-project"), "{content}");
        assert!(!content.contains("old-global"), "{content}");
    }

    #[test]
    fn folders_from_the_git_root_down_are_joined_root_first() {
        let (root, config) = project();
        let sub = root.path().join("crates/app");
        write(&root.path().join("AGENTS.md"), "root-rules");
        write(&root.path().join("crates/CLAUDE.md"), "crates-rules");
        write(&sub.join("AGENTS.md"), "app-rules");
        let content = load_in(&sub, Some(config.path())).unwrap().instructions;
        assert_eq!(content, "root-rules\n\ncrates-rules\n\napp-rules");
    }

    #[test]
    fn without_a_git_root_only_the_project_folder_counts() {
        let parent = TempDir::new().unwrap();
        let config = TempDir::new().unwrap();
        let sub = parent.path().join("sub");
        write(&parent.path().join("AGENTS.md"), "parent-rules");
        write(&sub.join("AGENTS.md"), "sub-rules");
        let content = load_in(&sub, Some(config.path())).unwrap().instructions;
        assert_eq!(content, "sub-rules");
    }

    #[test]
    fn global_agents_md_comes_first() {
        let (root, config) = project();
        write(&root.path().join("AGENTS.md"), "project-rules");
        write(&config.path().join("AGENTS.md"), "global-rules");
        let content = load_in(root.path(), Some(config.path()))
            .unwrap()
            .instructions;
        assert_eq!(content, "global-rules\n\nproject-rules");
    }

    // ── Memoization tests (#1232 §3b) ──────────────────────────────────
    //
    // The cache is process-wide. Tests below MUST be isolated by
    // using their own TempDir (different canonical paths → different
    // cache keys) and call `clear_cache_for_tests()` defensively in
    // case a future test mutates a shared path. The TempDir-per-test
    // pattern means concurrent test runs don't fight over keys.

    /// Cache hit: same project_root, no file mutations → second
    /// `load()` reads zero bytes from disk and returns identical content.
    ///
    /// We can't directly observe "no disk I/O happened" without
    /// instrumentation, so we use the inotify-style proxy: read once,
    /// snapshot the mtime, do a flurry of loads, confirm the cached
    /// content matches AND the file was never re-stat'd into a fresh
    /// entry (we'd see a different mtime if it were).
    #[test]
    fn test_cache_hit_skips_disk_reread() {
        let _guard = MEMORY_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        clear_cache_for_tests();
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("CLAUDE.md");
        std::fs::write(&path, "# pinned content\n- entry one").unwrap();

        let first = load_in(tmp.path(), None).unwrap().instructions;
        assert!(first.contains("entry one"));

        // Hammer the cache. Pre-fix this would have hit disk N times.
        // The output must stay byte-identical to the first read because
        // nothing on disk changed and the cache must serve every call.
        for _ in 0..10 {
            let again = load_in(tmp.path(), None).unwrap().instructions;
            assert_eq!(again, first, "cache must serve identical bytes");
        }

        // Snapshot the cache entry directly to confirm we recorded
        // exactly one entry for this canonical path (i.e. didn't
        // re-insert on every call).
        let canonical = path.canonicalize().unwrap();
        let map = cache().lock().unwrap_or_else(|p| p.into_inner());
        let entry = map.get(&canonical).expect("path must be cached");
        assert_eq!(entry.content, "# pinned content\n- entry one");
        assert_eq!(entry.len, std::fs::metadata(&path).unwrap().len());
    }

    /// Cache invalidation via direct disk mutation (an edit that grows
    /// the file). This pins the
    /// `len` half of the `(mtime, len)` invariant: if mtime were the
    /// only key and the filesystem had coarse resolution, a same-
    /// second edit could slip through. Growing the file changes len
    /// even if mtime didn't, so the cache MUST refresh.
    #[test]
    fn test_cache_invalidates_on_size_change() {
        let _guard = MEMORY_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        clear_cache_for_tests();
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("CLAUDE.md");
        std::fs::write(&path, "short").unwrap();

        let before = load_in(tmp.path(), None).unwrap().instructions;
        assert!(before.contains("short"));

        // Overwrite with a larger payload. Even on coarse-mtime
        // filesystems the len delta forces a cache refresh.
        std::fs::write(&path, "this is much longer content than before").unwrap();
        let after = load_in(tmp.path(), None).unwrap().instructions;
        assert!(
            after.contains("much longer"),
            "len-delta must trigger a refresh; got: {after:?}"
        );
    }

    /// Different project roots get separate cache entries — the cache
    /// is keyed on the canonical file path, not the project root.
    /// Two TempDirs each with their own CLAUDE.md must not
    /// cross-contaminate.
    #[test]
    fn test_cache_isolates_by_path() {
        let _guard = MEMORY_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        clear_cache_for_tests();
        let proj_a = TempDir::new().unwrap();
        let proj_b = TempDir::new().unwrap();
        std::fs::write(proj_a.path().join("CLAUDE.md"), "alpha-content").unwrap();
        std::fs::write(proj_b.path().join("CLAUDE.md"), "beta-content").unwrap();

        let a = load_in(proj_a.path(), None).unwrap().instructions;
        let b = load_in(proj_b.path(), None).unwrap().instructions;

        assert!(a.contains("alpha-content"));
        assert!(!a.contains("beta-content"));
        assert!(b.contains("beta-content"));
        assert!(!b.contains("alpha-content"));

        // Both paths are now cached independently. Toggle-load to
        // confirm neither cache entry was clobbered by the other.
        assert_eq!(load_in(proj_a.path(), None).unwrap().instructions, a);
        assert_eq!(load_in(proj_b.path(), None).unwrap().instructions, b);
    }

    /// Concurrent loads on the same project: the cache must serve
    /// all of them with at most ONE disk read. Models the bug-review
    /// scenario directly — parallel sub-agent fan-out hammering
    /// `memory::load` from N tokio tasks.
    #[test]
    fn test_concurrent_loads_share_cache() {
        let _guard = MEMORY_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        clear_cache_for_tests();
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("CLAUDE.md");
        std::fs::write(&path, "shared-by-many").unwrap();
        let project_root = tmp.path().to_path_buf();

        // 8 threads × 10 calls each = 80 loads. With the cache, only
        // the first thread's first call should actually hit disk;
        // the other 79 must return cached content.
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let pr = project_root.clone();
                std::thread::spawn(move || {
                    for _ in 0..10 {
                        let c = load_in(&pr, None).unwrap().instructions;
                        assert!(c.contains("shared-by-many"));
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().expect("thread panicked");
        }

        // Exactly one cache entry exists for this canonical path.
        let canonical = path.canonicalize().unwrap();
        let map = cache().lock().unwrap_or_else(|p| p.into_inner());
        assert!(
            map.contains_key(&canonical),
            "cache must contain entry for {canonical:?}"
        );
    }

    #[test]
    fn a_mentioned_files_folders_give_their_instruction_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("AGENTS.md"), "root rules").unwrap();
        std::fs::create_dir_all(root.join("src/api/v2")).unwrap();
        std::fs::write(root.join("src/CLAUDE.md"), "src rules").unwrap();
        std::fs::write(root.join("src/api/AGENTS.md"), "   ").unwrap();
        std::fs::write(root.join("src/api/v2/AGENTS.md"), "v2 rules").unwrap();
        std::fs::write(root.join("src/api/v2/CLAUDE.md"), "not this one").unwrap();
        std::fs::write(root.join("src/api/v2/lib.rs"), "").unwrap();
        std::fs::write(root.join("src/MEMORY.md"), "legacy").unwrap();
        let root = root.canonicalize().unwrap();

        let paths = |path: &str| -> Vec<PathBuf> {
            let found = nested_instruction_files(&root, Path::new(path));
            found.into_iter().map(|(file, _)| file).collect()
        };
        let files = paths("src/api/v2/lib.rs");
        assert_eq!(
            files,
            vec![
                root.join("src/CLAUDE.md"),
                root.join("src/api/v2/AGENTS.md")
            ],
            "root first; the project root's own and empty ones left out"
        );
        assert_eq!(
            paths("src"),
            vec![root.join("src/CLAUDE.md")],
            "a directory gives its own"
        );
        assert!(nested_instruction_files(&root, Path::new("AGENTS.md")).is_empty());
        assert!(nested_instruction_files(&root, Path::new("missing.rs")).is_empty());
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("AGENTS.md"), "x").unwrap();
        std::fs::write(outside.path().join("f.rs"), "").unwrap();
        assert!(nested_instruction_files(&root, &outside.path().join("f.rs")).is_empty());
    }

    /// Reads instructions in the made-up home of the test below.
    #[test]
    #[cfg(unix)]
    #[ignore = "run by a_link_into_a_programs_own_data_isnt_read"]
    fn in_a_made_up_home() {
        let Some(home) = std::env::var_os("MADE_UP_HOME").map(PathBuf::from) else {
            return;
        };
        for (name, read) in [
            ("koda-sign-in", false),
            ("koda-keys", false),
            ("koda-settings", false),
            ("ssh-key", false),
            ("codex", false),
            ("shared", true),
            ("claude", true),
        ] {
            let root = home.join("projects").join(name);
            let config = home.join("projects/empty");
            let memory = load_in(&root, Some(&config)).unwrap().instructions;
            let files = loaded_files_in(&root, Some(&config)).len();
            let nested = nested_instruction_files(&root, Path::new("sub/a.txt")).len();
            let global = load_in(&config, Some(&root)).unwrap().instructions;
            let expected = if read { "made up" } else { "" };
            assert_eq!(memory, expected, "{name}");
            assert_eq!(global, expected, "{name}, the global one");
            assert_eq!((files, nested), (usize::from(read), usize::from(read)));
        }
        // A link that is switched all the while gives nothing away either.
        let root = home.join("projects/switched");
        let link = root.join("AGENTS.md");
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let next = root.join("next");
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    for to in ["dotfiles/instructions", ".config/koda/config.toml"] {
                        let _ = std::os::unix::fs::symlink(home.join(to), &next);
                        let _ = std::fs::rename(&next, &link);
                    }
                }
            });
            let read = (0..2_000).filter(|_| {
                let memory = load_in(&root, None).unwrap();
                memory.instructions.contains("settings")
            });
            let read = read.count();
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(read, 0, "of 2,000 times");
        });
        println!("read");
    }

    /// A project's `AGENTS.md` may be a link, but not into a program's own data.
    #[test]
    #[cfg(unix)]
    fn a_link_into_a_programs_own_data_isnt_read() {
        let dir = TempDir::new().unwrap();
        let home = dir.path().canonicalize().unwrap();
        for (project, file) in [
            ("koda-sign-in", ".config/koda/mcp_oauth/server.json"),
            ("koda-keys", ".config/koda/db/koda.db"),
            ("koda-settings", ".config/koda/config.toml"),
            ("ssh-key", ".ssh/id_ed25519"),
            ("codex", ".codex/auth.json"),
            ("shared", "dotfiles/instructions"),
            ("claude", ".claude/CLAUDE.md"),
        ] {
            let settings = file.ends_with("config.toml");
            write(
                &home.join(file),
                if settings { "settings" } else { "made up" },
            );
            let root = home.join("projects").join(project);
            std::fs::create_dir_all(root.join(".git")).unwrap();
            write(&root.join("sub/a.txt"), "x");
            for folder in ["", "sub"] {
                let up = if folder.is_empty() {
                    "../.."
                } else {
                    "../../.."
                };
                std::os::unix::fs::symlink(
                    Path::new(up).join(file),
                    root.join(folder).join("AGENTS.md"),
                )
                .unwrap();
            }
        }
        for project in ["empty", "switched"] {
            std::fs::create_dir_all(home.join("projects").join(project).join(".git")).unwrap();
        }
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::in_a_made_up_home", "--ignored"])
            .arg("--nocapture")
            .env("HOME", &home)
            .env("MADE_UP_HOME", &home)
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&run.stdout).into_owned()
            + &String::from_utf8_lossy(&run.stderr);
        assert!(run.status.success() && said.contains("read"), "{said}");
    }
}
