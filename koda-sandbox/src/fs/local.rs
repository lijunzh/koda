//! [`LocalFileSystem`] — direct, unsandboxed [`FileSystem`] impl
//! (Phase 2b of #934).
//!
//! Uses `tokio::fs` for the IO methods so it stays cooperatively async,
//! and `spawn_blocking` for the CPU/sync-blocking ones (glob expansion,
//! recursive walk for grep). No policy enforcement happens here — that's
//! `SandboxedFileSystem`'s job. This impl exists for:
//!
//! 1. Reads, and writes on a machine with no sandbox, in Koda's own process.
//! 2. The worker, which does the work with it inside the kernel sandbox.
//! 3. Unit tests for the file tools — much faster than spinning up a worker
//!    process per test.
//!
//! ## Why not just use `std::fs` synchronously?
//!
//! The trait has to be `async`: a write may round-trip to a worker. With
//! sync `std::fs` each call would block the runtime thread.
//!
//! ## Why `spawn_blocking` for glob/grep?
//!
//! Neither `glob` nor `ignore` ship async APIs (recursive directory
//! walks are inherently CPU-bound for large trees anyway), so we
//! offload them to the runtime's blocking pool. Same shape `tokio::fs`
//! uses internally.

use crate::fs::{Entry, FileSystem, FsError, FsResult, GrepMatch, Metadata};
use async_trait::async_trait;
use std::path::{Path, PathBuf};
use tokio::fs;

/// Write `content` to `path` atomically: write to a sibling temp file,
/// then `rename` over the destination.
///
/// **Why this matters for #1281**: `fs::write(target, ...)` on a
/// symlink follows the link and clobbers the link's target. Our
/// `verify_mutation_safe` call rejects escaping symlinks *before* the
/// write, but the gap between check and write is a TOCTOU window. With
/// atomic write, even if an attacker swaps `target` for an escaping
/// symlink in that window:
///
/// 1. We write to `<parent>/.koda-write-<rand>.tmp` (a fresh inode that
///    can't be a symlink because we just created it via
///    `OpenOptions::create_new`).
/// 2. We `rename(tmp, target)`. On Unix, `rename` over a symlink
///    *replaces the symlink itself* with our regular file — the link's
///    target is never touched.
///
/// So the worst case after a swap-attack is that `target` becomes a
/// regular file with our new content, which is what the caller asked
/// for in the first place. The escaping target file is unaffected.
///
/// A fresh inode would otherwise get default permissions, so a rewrite keeps
/// the target's. The temp file is created owner-only and takes them last:
/// tightening it afterwards wouldn't do, because a descriptor another process
/// opened in the meantime keeps reading.
///
/// On error, the temp file is best-effort cleaned up; if cleanup fails
/// we log and ignore (the temp leak is harmless and we don't want to
/// shadow the real error).
async fn atomic_write(target: &Path, content: &[u8]) -> FsResult<()> {
    let parent = target.parent().ok_or_else(|| {
        FsError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("target {} has no parent directory", target.display()),
        ))
    })?;

    // Random suffix avoids collisions if two writes race on the same
    // file. We use the nanosecond timestamp + a small counter from
    // SystemTime; pulling in `rand` for one number would be overkill.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unnamed".to_string());
    let tmp_name = format!(".koda-write-{pid}-{nanos}-{file_name}.tmp");
    let tmp_path = parent.join(tmp_name);

    // Write content. Using OpenOptions::create_new guarantees we get a
    // brand-new inode (errors EEXIST otherwise), which means there is
    // no symlink to follow at this layer.
    use tokio::io::AsyncWriteExt as _;
    let kept = kept_permissions(target).await;
    let mut file = create_temp(&tmp_path, kept.as_ref()).await?;
    if let Err(e) = file.write_all(content).await {
        // Clean up the partial temp file.
        let _ = fs::remove_file(&tmp_path).await;
        return Err(FsError::Io(e));
    }
    if let Some(permissions) = kept
        && let Err(e) = file.set_permissions(permissions).await
    {
        let _ = fs::remove_file(&tmp_path).await;
        return Err(FsError::Io(e));
    }
    if let Err(e) = file.sync_all().await {
        let _ = fs::remove_file(&tmp_path).await;
        return Err(FsError::Io(e));
    }
    drop(file); // close before rename

    if let Err(e) = fs::rename(&tmp_path, target).await {
        let _ = fs::remove_file(&tmp_path).await;
        return Err(FsError::Io(e));
    }
    Ok(())
}

/// Create the temp file for [`atomic_write`]. With permissions to keep it is
/// owner-only from the moment it exists; a new file follows the umask.
async fn create_temp(
    path: &Path,
    kept: Option<&std::fs::Permissions>,
) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    if kept.is_some() {
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = kept;
    options.open(path).await
}

/// The permissions a rewrite of `target` keeps. `None` for a new file, or for
/// a symlink, which the rename replaces rather than writes through. Setuid and
/// setgid are dropped: they belong to the old contents.
async fn kept_permissions(target: &Path) -> Option<std::fs::Permissions> {
    let metadata = fs::symlink_metadata(target).await.ok()?;
    if !metadata.is_file() {
        return None;
    }
    let mut permissions = metadata.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        permissions.set_mode(permissions.mode() & 0o777);
    }
    Some(permissions)
}

/// Split a glob pattern into the directories it names outright and the rest.
/// A walk starts in those directories, which is how naming an ignored
/// directory reaches inside it. The last component always goes in the rest.
fn split_literal_dirs(pattern: &str) -> (PathBuf, PathBuf) {
    let components: Vec<_> = Path::new(pattern).components().collect();
    let literal = components
        .iter()
        .take(components.len().saturating_sub(1))
        .take_while(|c| !c.as_os_str().to_string_lossy().contains(['*', '?', '[']))
        .count();
    let (dirs, rest) = components.split_at(literal);
    (dirs.iter().collect(), rest.iter().collect())
}

/// Walk from `start`, skipping ignored files and `.git`, no deeper than `rest`
/// can match. `*` stops at a directory, so without `**` that's one level per
/// component.
fn glob_walk(start: &Path, rest: &Path) -> ignore::Walk {
    let recursive = rest.components().any(|c| c.as_os_str() == "**");
    ignore::WalkBuilder::new(start)
        .hidden(false)
        .max_depth((!recursive).then(|| rest.components().count()))
        .filter_entry(|entry| entry.depth() == 0 || entry.file_name() != ".git")
        .build()
}

/// Unsandboxed, in-process [`FileSystem`].
///
/// Construct with `LocalFileSystem::new()` (or `Default`) — there's
/// nothing to configure. Cheap to clone (zero state).
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalFileSystem;

impl LocalFileSystem {
    /// Construct a new [`LocalFileSystem`].
    pub const fn new() -> Self {
        Self
    }
}

#[async_trait]
impl FileSystem for LocalFileSystem {
    async fn read(&self, path: &Path, max_bytes: Option<usize>) -> FsResult<Vec<u8>> {
        // Opening a FIFO blocks until a writer appears, and a device can
        // stream forever. Directories keep their usual OS error.
        let meta = fs::metadata(path).await?;
        if !meta.is_file() && !meta.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{} is not a regular file", path.display()),
            )
            .into());
        }
        let mut buf = fs::read(path).await?;
        if let Some(cap) = max_bytes
            && buf.len() > cap
        {
            buf.truncate(cap);
        }
        Ok(buf)
    }

    async fn write(&self, path: &Path, content: &[u8]) -> FsResult<usize> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            // Match the existing Write tool contract — create any
            // missing parent dirs so the LLM doesn't have to mkdir
            // before writing. `create_dir_all` is a no-op if it
            // already exists.
            fs::create_dir_all(parent).await?;
        }
        // Atomic temp+rename rather than fs::write — see [`atomic_write`].
        // This is the second half of the #1281 defense: even if a
        // symlink swap slips past verify_mutation_safe, the rename
        // replaces the symlink itself, not its target.
        atomic_write(path, content).await?;
        Ok(content.len())
    }

    async fn edit(
        &self,
        path: &Path,
        old_string: &str,
        new_string: &str,
        all: bool,
    ) -> FsResult<usize> {
        let original = fs::read_to_string(path).await?;
        let (replaced, count) = if all {
            // matches() doesn't construct intermediate strings — count
            // first so we know whether to bail before allocating.
            let n = original.matches(old_string).count();
            if n == 0 {
                return Err(FsError::EditNotFound {
                    path: path.to_path_buf(),
                });
            }
            (original.replace(old_string, new_string), n)
        } else if original.contains(old_string) {
            // Replace exactly one occurrence — `replacen` does
            // exactly this and avoids the second pass `replace` would do.
            (original.replacen(old_string, new_string, 1), 1)
        } else {
            return Err(FsError::EditNotFound {
                path: path.to_path_buf(),
            });
        };
        // `count` is what we return; bind a no-op ref to the buffer
        // so future maintainers don't "clean up" the destructure.
        let _ = &replaced;
        // Atomic write so an in-flight symlink swap can't redirect the
        // edit's payload to a file outside the project (#1281).
        atomic_write(path, replaced.as_bytes()).await?;
        Ok(count)
    }

    async fn glob(&self, pattern: &str, root: &Path) -> FsResult<Vec<PathBuf>> {
        // The walk is sync; offload to spawn_blocking so we don't park
        // a runtime worker.
        let pattern = pattern.to_string();
        let root = root.to_path_buf();
        tokio::task::spawn_blocking(move || -> FsResult<Vec<PathBuf>> {
            let (dirs, rest) = split_literal_dirs(&pattern);
            let matcher = glob::Pattern::new(&rest.to_string_lossy()).map_err(|e| {
                FsError::InvalidPattern {
                    message: format!("glob pattern {pattern:?}: {e}"),
                }
            })?;
            // `*` stops at a directory, as it does in a shell. A leading
            // dot needs no literal match: `**/*.yml` should find
            // `.github/ci.yml`.
            let options = glob::MatchOptions {
                case_sensitive: true,
                require_literal_separator: true,
                require_literal_leading_dot: false,
            };
            // Joining keeps an absolute pattern absolute.
            let start = root.join(dirs);
            let mut out: Vec<PathBuf> = glob_walk(&start, &rest)
                .filter_map(Result::ok)
                .filter(|entry| entry.depth() > 0)
                .filter(|entry| {
                    entry
                        .path()
                        .strip_prefix(&start)
                        .is_ok_and(|path| matcher.matches_path_with(path, options))
                })
                .map(ignore::DirEntry::into_path)
                .collect();
            // Sorted output = deterministic for snapshot tests + LLM
            // context stability.
            out.sort();
            Ok(out)
        })
        .await
        .map_err(|e| FsError::Transport {
            message: format!("glob spawn_blocking join error: {e}"),
        })?
    }

    async fn grep(
        &self,
        pattern: &str,
        root: &Path,
        include: Option<&str>,
    ) -> FsResult<Vec<GrepMatch>> {
        let pattern = pattern.to_string();
        let include = include.map(str::to_string);
        let root = root.to_path_buf();
        tokio::task::spawn_blocking(move || -> FsResult<Vec<GrepMatch>> {
            let re = regex::Regex::new(&pattern).map_err(|e| FsError::InvalidPattern {
                message: format!("grep regex {pattern:?}: {e}"),
            })?;
            let include_glob = include
                .as_ref()
                .map(|g| {
                    glob::Pattern::new(g).map_err(|e| FsError::InvalidPattern {
                        message: format!("grep include {g:?}: {e}"),
                    })
                })
                .transpose()?;

            let mut matches = Vec::new();
            // `ignore::Walk` honors .gitignore + .ignore by default —
            // this is exactly what we want for grep so the LLM doesn't
            // get drowned in node_modules/target/.git matches.
            for entry in ignore::Walk::new(&root) {
                let entry = match entry {
                    Ok(e) => e,
                    Err(_) => continue, // permission denied on a subdir, etc.
                };
                if !entry.file_type().is_some_and(|t| t.is_file()) {
                    continue;
                }
                let path = entry.path();
                if let Some(g) = &include_glob {
                    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    if !g.matches(name) {
                        continue;
                    }
                }
                // read_to_string fails on binary files (non-UTF8) —
                // skip them silently. Matches `rg`'s default behavior
                // and avoids dumping garbage at the LLM.
                let content = match std::fs::read_to_string(path) {
                    Ok(c) => c,
                    Err(_) => continue,
                };
                for (lineno, line) in content.lines().enumerate() {
                    if re.is_match(line) {
                        matches.push(GrepMatch {
                            path: path.to_path_buf(),
                            line: lineno + 1, // 1-based per the IPC contract
                            text: line.to_string(),
                        });
                    }
                }
            }
            Ok(matches)
        })
        .await
        .map_err(|e| FsError::Transport {
            message: format!("grep spawn_blocking join error: {e}"),
        })?
    }

    async fn list(&self, path: &Path, recursive: bool, most: usize) -> FsResult<Vec<Entry>> {
        let mut entries = Vec::new();
        if !recursive {
            let mut reader = fs::read_dir(path).await?;
            while entries.len() < most
                && let Some(entry) = reader.next_entry().await?
            {
                entries.push(Entry {
                    is_dir: entry.file_type().await?.is_dir(),
                    path: entry.path(),
                });
            }
            return Ok(entries);
        }
        let root = path.to_path_buf();
        let walked = tokio::task::spawn_blocking(move || {
            ignore::WalkBuilder::new(&root)
                .hidden(true) // skip hidden files/dirs (dotfiles)
                .git_ignore(true)
                // Common build and dependency folders, even without a .gitignore.
                .filter_entry(|entry| {
                    let name = entry.file_name().to_string_lossy();
                    !matches!(
                        name.as_ref(),
                        "target"
                            | "node_modules"
                            | "__pycache__"
                            | ".git"
                            | "dist"
                            | "build"
                            | ".next"
                            | ".cache"
                    )
                })
                .build()
                .flatten()
                .filter(|entry| entry.path() != root)
                .take(most)
                .map(|entry| Entry {
                    is_dir: entry.path().is_dir(),
                    path: entry.into_path(),
                })
                .collect()
        });
        walked.await.map_err(|e| FsError::Transport {
            message: format!("list spawn_blocking join error: {e}"),
        })
    }

    async fn stat(&self, path: &Path) -> FsResult<Metadata> {
        // symlink_metadata = lstat = does NOT follow the final
        // component. We need this so `is_symlink` is meaningful
        // (regular `metadata` would always report the target's type).
        let m = fs::symlink_metadata(path).await?;
        Ok(Metadata {
            size: m.len(),
            is_dir: m.is_dir(),
            is_symlink: m.file_type().is_symlink(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// Cheap helper — every test wants a tempdir + LocalFS pair.
    fn fixture() -> (TempDir, LocalFileSystem) {
        (TempDir::new().expect("tempdir"), LocalFileSystem::new())
    }

    // ── read ────────────────────────────────────────────────────────

    #[tokio::test]
    async fn read_returns_full_contents_when_no_cap() {
        let (dir, fs) = fixture();
        let path = dir.path().join("hello.txt");
        std::fs::write(&path, b"hello world").unwrap();
        let got = fs.read(&path, None).await.unwrap();
        assert_eq!(got, b"hello world");
    }

    #[tokio::test]
    async fn read_truncates_to_max_bytes() {
        let (dir, fs) = fixture();
        let path = dir.path().join("big.txt");
        std::fs::write(&path, b"abcdefghij").unwrap();
        let got = fs.read(&path, Some(4)).await.unwrap();
        assert_eq!(got, b"abcd");
    }

    #[tokio::test]
    async fn read_max_bytes_above_size_returns_full_file() {
        // Cap higher than file size must NOT pad or error — just
        // return what's there.
        let (dir, fs) = fixture();
        let path = dir.path().join("small.txt");
        std::fs::write(&path, b"hi").unwrap();
        let got = fs.read(&path, Some(1024)).await.unwrap();
        assert_eq!(got, b"hi");
    }

    #[tokio::test]
    async fn read_missing_file_returns_io_error() {
        let (dir, fs) = fixture();
        let err = fs
            .read(&dir.path().join("nope"), None)
            .await
            .expect_err("missing file must error");
        assert!(matches!(err, FsError::Io(_)));
    }

    // ── write ───────────────────────────────────────────────────────

    #[tokio::test]
    async fn write_creates_file_and_returns_byte_count() {
        let (dir, fs) = fixture();
        let path = dir.path().join("out.txt");
        let n = fs.write(&path, b"abc").await.unwrap();
        assert_eq!(n, 3);
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
    }

    #[tokio::test]
    async fn write_creates_missing_parent_dirs() {
        // The Write tool's contract creates parents — LLMs forget to
        // mkdir before writing constantly, so we accept it.
        let (dir, fs) = fixture();
        let path = dir.path().join("a/b/c/deep.txt");
        let n = fs.write(&path, b"hi").await.unwrap();
        assert_eq!(n, 2);
        assert!(path.exists());
    }

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn write_keeps_existing_permissions() {
        let (dir, fs) = fixture();
        for mode in [0o755, 0o600, 0o640, 0o444] {
            let path = dir.path().join(format!("file-{mode:o}"));
            std::fs::write(&path, "before").unwrap();
            set_mode(&path, mode);
            fs.write(&path, b"after").await.unwrap();
            assert_eq!(mode_of(&path), mode);
            assert_eq!(std::fs::read(&path).unwrap(), b"after");
        }
    }

    /// The window a final-mode test can't see: an open descriptor survives a
    /// later chmod, so the temp file has to start private.
    #[cfg(unix)]
    #[tokio::test]
    async fn temp_file_for_a_rewrite_starts_owner_only() {
        let (dir, _fs) = fixture();
        for mode in [0o600, 0o644, 0o755] {
            let target = dir.path().join(format!("target-{mode:o}"));
            std::fs::write(&target, "before").unwrap();
            set_mode(&target, mode);
            let tmp = dir.path().join(format!("tmp-{mode:o}"));

            let kept = kept_permissions(&target).await;
            assert!(kept.is_some());
            let _file = create_temp(&tmp, kept.as_ref()).await.unwrap();

            assert_eq!(mode_of(&tmp), 0o600, "target mode {mode:o}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn write_of_a_new_file_follows_the_umask() {
        let (dir, fs) = fixture();
        let plain = dir.path().join("plain");
        std::fs::write(&plain, "x").unwrap();
        let path = dir.path().join("new");

        fs.write(&path, b"x").await.unwrap();

        assert_eq!(mode_of(&path), mode_of(&plain));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn write_drops_setuid_and_setgid() {
        let (dir, fs) = fixture();
        let path = dir.path().join("tool");
        std::fs::write(&path, "before").unwrap();
        set_mode(&path, 0o6755);
        fs.write(&path, b"after").await.unwrap();
        assert_eq!(mode_of(&path), 0o755);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn write_replacing_a_symlink_does_not_take_its_targets_mode() {
        let (dir, fs) = fixture();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::write(&elsewhere, "secret").unwrap();
        set_mode(&elsewhere, 0o777);
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();

        fs.write(&link, b"new").await.unwrap();

        assert_ne!(mode_of(&link), 0o777);
        assert_eq!(std::fs::read(&elsewhere).unwrap(), b"secret");
    }

    #[tokio::test]
    async fn write_overwrites_existing_file() {
        let (dir, fs) = fixture();
        let path = dir.path().join("over.txt");
        std::fs::write(&path, b"old contents").unwrap();
        fs.write(&path, b"new").await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
    }

    // ── edit ────────────────────────────────────────────────────────

    #[tokio::test]
    async fn edit_replaces_first_occurrence_when_all_false() {
        let (dir, fs) = fixture();
        let path = dir.path().join("e.txt");
        std::fs::write(&path, b"foo bar foo baz foo").unwrap();
        let n = fs.edit(&path, "foo", "FOO", false).await.unwrap();
        assert_eq!(n, 1);
        assert_eq!(std::fs::read(&path).unwrap(), b"FOO bar foo baz foo");
    }

    #[tokio::test]
    async fn edit_replaces_all_occurrences_when_all_true() {
        let (dir, fs) = fixture();
        let path = dir.path().join("e.txt");
        std::fs::write(&path, b"foo bar foo baz foo").unwrap();
        let n = fs.edit(&path, "foo", "FOO", true).await.unwrap();
        assert_eq!(n, 3);
        assert_eq!(std::fs::read(&path).unwrap(), b"FOO bar FOO baz FOO");
    }

    #[tokio::test]
    async fn edit_missing_old_string_returns_edit_not_found() {
        // Hard fail rather than silent no-op — LLMs are bad at
        // verifying their own context. Surfacing the mismatch early
        // gives them a chance to re-read the file.
        let (dir, fs) = fixture();
        let path = dir.path().join("e.txt");
        std::fs::write(&path, b"hello").unwrap();
        let err = fs
            .edit(&path, "world", "X", false)
            .await
            .expect_err("must fail");
        assert!(matches!(err, FsError::EditNotFound { .. }));
        // File must be unchanged.
        assert_eq!(std::fs::read(&path).unwrap(), b"hello");
    }

    // ── glob ────────────────────────────────────────────────────────

    #[tokio::test]
    async fn glob_matches_files_relative_to_root() {
        let (dir, fs) = fixture();
        std::fs::write(dir.path().join("a.rs"), b"").unwrap();
        std::fs::write(dir.path().join("b.rs"), b"").unwrap();
        std::fs::write(dir.path().join("c.txt"), b"").unwrap();
        let got = fs.glob("*.rs", dir.path()).await.unwrap();
        assert_eq!(got.len(), 2);
        // Sorted ordering contract.
        assert!(got[0].file_name().unwrap() < got[1].file_name().unwrap());
    }

    #[tokio::test]
    async fn glob_recursive_pattern_works() {
        let (dir, fs) = fixture();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("top.rs"), b"").unwrap();
        std::fs::write(dir.path().join("sub/inner.rs"), b"").unwrap();
        let got = fs.glob("**/*.rs", dir.path()).await.unwrap();
        assert_eq!(got.len(), 2);
    }

    #[tokio::test]
    async fn glob_invalid_pattern_returns_invalid_pattern() {
        let (dir, fs) = fixture();
        // `[` opens a character class that's never closed — definitely
        // invalid in any glob dialect.
        let err = fs
            .glob("[abc", dir.path())
            .await
            .expect_err("invalid pattern must error");
        assert!(matches!(err, FsError::InvalidPattern { .. }));
    }

    /// A git project with `target/` ignored and one file on each side of it.
    fn ignoring_fixture() -> (TempDir, LocalFileSystem) {
        let (dir, fs) = fixture();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".gitignore"), b"target/\n").unwrap();
        std::fs::create_dir_all(dir.path().join("target/debug")).unwrap();
        std::fs::write(dir.path().join("target/debug/built.rs"), b"").unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), b"").unwrap();
        (dir, fs)
    }

    fn relative(dir: &TempDir, paths: Vec<PathBuf>) -> Vec<PathBuf> {
        paths
            .into_iter()
            .map(|p| p.strip_prefix(dir.path()).unwrap().to_path_buf())
            .collect()
    }

    #[tokio::test]
    async fn glob_skips_ignored_files() {
        let (dir, fs) = ignoring_fixture();
        let got = fs.glob("**/*.rs", dir.path()).await.unwrap();
        assert_eq!(relative(&dir, got), [Path::new("src/lib.rs")]);
    }

    #[tokio::test]
    async fn glob_reaches_an_ignored_directory_it_names() {
        let (dir, fs) = ignoring_fixture();
        let got = fs.glob("target/**/*.rs", dir.path()).await.unwrap();
        assert_eq!(relative(&dir, got), [Path::new("target/debug/built.rs")]);

        let got = fs.glob("*.rs", &dir.path().join("target/debug")).await;
        assert_eq!(got.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn glob_finds_hidden_files_but_stays_out_of_git() {
        let (dir, fs) = ignoring_fixture();
        std::fs::create_dir(dir.path().join(".github")).unwrap();
        std::fs::write(dir.path().join(".github/ci.yml"), b"").unwrap();
        std::fs::write(dir.path().join(".git/config.yml"), b"").unwrap();
        let got = fs.glob("**/*.yml", dir.path()).await.unwrap();
        assert_eq!(relative(&dir, got), [Path::new(".github/ci.yml")]);
    }

    #[tokio::test]
    async fn glob_star_stays_inside_one_directory() {
        let (dir, fs) = fixture();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("top.rs"), b"").unwrap();
        std::fs::write(dir.path().join("sub/inner.rs"), b"").unwrap();
        let got = fs.glob("*.rs", dir.path()).await.unwrap();
        assert_eq!(relative(&dir, got), [Path::new("top.rs")]);
    }

    #[test]
    fn glob_walks_only_as_deep_as_the_pattern_reaches() {
        let (dir, _fs) = fixture();
        std::fs::create_dir_all(dir.path().join("a/b/c")).unwrap();
        std::fs::write(dir.path().join("a/b/c/deep.rs"), b"").unwrap();
        let deepest = |pattern: &str| {
            let (_, rest) = split_literal_dirs(pattern);
            glob_walk(dir.path(), &rest)
                .filter_map(Result::ok)
                .map(|entry| entry.depth())
                .max()
                .unwrap()
        };
        assert_eq!(deepest("*.rs"), 1);
        assert_eq!(deepest("deep.rs"), 1);
        assert_eq!(deepest("*/*.rs"), 2);
        assert_eq!(deepest("**/*.rs"), 4);
        assert_eq!(deepest("*/**/*.rs"), 4);
    }

    #[tokio::test]
    async fn glob_keeps_absolute_patterns_and_directories() {
        let (dir, fs) = fixture();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/inner.rs"), b"").unwrap();
        let elsewhere = TempDir::new().unwrap();
        let pattern = format!("{}/s*", dir.path().display());
        let got = fs.glob(&pattern, elsewhere.path()).await.unwrap();
        assert_eq!(relative(&dir, got), [Path::new("sub")]);
    }

    // ── grep ────────────────────────────────────────────────────────

    #[tokio::test]
    async fn grep_finds_matches_with_line_numbers() {
        let (dir, fs) = fixture();
        std::fs::write(dir.path().join("a.txt"), b"hello\nworld\nhello again\n").unwrap();
        let got = fs.grep("hello", dir.path(), None).await.unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].line, 1);
        assert_eq!(got[1].line, 3);
        assert!(got[0].text.contains("hello"));
    }

    #[tokio::test]
    async fn grep_respects_include_filter() {
        let (dir, fs) = fixture();
        std::fs::write(dir.path().join("a.rs"), b"fn target() {}").unwrap();
        std::fs::write(dir.path().join("b.txt"), b"fn target() {}").unwrap();
        let got = fs.grep("target", dir.path(), Some("*.rs")).await.unwrap();
        assert_eq!(got.len(), 1);
        assert!(got[0].path.extension().unwrap() == "rs");
    }

    #[tokio::test]
    async fn grep_skips_binary_files_silently() {
        // Real-world grepping always trips over binary files — we
        // skip rather than error so the LLM gets clean text-only
        // matches.
        let (dir, fs) = fixture();
        std::fs::write(dir.path().join("a.txt"), b"hello text\n").unwrap();
        // Mixed binary content — has a NUL and high bytes — read_to_string
        // will fail on the unpaired surrogate.
        std::fs::write(dir.path().join("b.bin"), b"\x00\xc3\x28hello\x00\xc3\x28").unwrap();
        let got = fs.grep("hello", dir.path(), None).await.unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].path.extension().unwrap(), "txt");
    }

    #[tokio::test]
    async fn grep_invalid_regex_returns_invalid_pattern() {
        let (dir, fs) = fixture();
        std::fs::write(dir.path().join("a.txt"), b"x").unwrap();
        let err = fs
            .grep("[unclosed", dir.path(), None)
            .await
            .expect_err("invalid regex must error");
        assert!(matches!(err, FsError::InvalidPattern { .. }));
    }

    #[tokio::test]
    async fn grep_honors_ignore_files() {
        // The `ignore` crate's default walker reads .ignore (and
        // .gitignore inside a git repo) — that's the whole reason we
        // picked it over plain walkdir. We use .ignore here because it
        // works without initializing a git repo in the tempdir.
        let (dir, fs) = fixture();
        std::fs::write(dir.path().join(".ignore"), b"ignored.txt\n").unwrap();
        std::fs::write(dir.path().join("ignored.txt"), b"target line").unwrap();
        std::fs::write(dir.path().join("kept.txt"), b"target line").unwrap();
        let got = fs.grep("target", dir.path(), None).await.unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].path.file_name().unwrap(), "kept.txt");
    }

    // ── stat ────────────────────────────────────────────────────────

    #[tokio::test]
    async fn stat_reports_file_size_and_type() {
        let (dir, fs) = fixture();
        let path = dir.path().join("s.txt");
        std::fs::write(&path, b"abcdef").unwrap();
        let m = fs.stat(&path).await.unwrap();
        assert_eq!(m.size, 6);
        assert!(!m.is_dir);
        assert!(!m.is_symlink);
    }

    #[tokio::test]
    async fn stat_reports_directory() {
        let (dir, fs) = fixture();
        let m = fs.stat(dir.path()).await.unwrap();
        assert!(m.is_dir);
        assert!(!m.is_symlink);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stat_reports_symlink_without_following() {
        // Critical for the symlink-defense work in Phase 2f — we need
        // to know the path itself is a link, not its target's type.
        let (dir, fs) = fixture();
        let target = dir.path().join("real.txt");
        std::fs::write(&target, b"target").unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let m = fs.stat(&link).await.unwrap();
        assert!(m.is_symlink);
        assert!(!m.is_dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn read_rejects_a_fifo_instead_of_blocking() {
        // With no writer, opening the pipe would block forever.
        let (dir, fs) = fixture();
        let pipe = dir.path().join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap();
        assert!(made.success());

        let err = fs.read(&pipe, None).await.unwrap_err();
        assert!(err.to_string().contains("not a regular file"), "{err}");
    }
}
