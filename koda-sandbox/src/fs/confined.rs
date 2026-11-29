//! [`ConfinedFileSystem`]: a [`FileSystem`] that sees one folder and
//! nothing else, for an agent Koda runs for itself there (memory
//! consolidation).
//!
//! The file tools reach the disk through a [`FileSystem`], so this is
//! the place where "inside the folder" is decided for what they read and
//! write, whatever path a model gives them:
//!
//! - **Inside the folder, through no link.** A path is taken with its
//!   links resolved (the part of it that exists; the rest is yet to be
//!   made) and must then be under the folder, itself resolved. A path
//!   that names a symbolic link is refused, so a link inside the folder
//!   that points out of it is never followed.
//! - **Not the folder's own bookkeeping.** A path with a component in
//!   `hidden` (`.git`, say) is refused: the baseline that says what
//!   changed is not the agent's to read or change.
//! - **Writes only where told.** With `writable` set, `write` and `edit`
//!   take those files and no other.
//! - **Searches stay inside.** `glob` and `grep` start under the folder,
//!   a glob pattern may not be absolute or step up with `..`, and what
//!   they find is dropped unless it passes the same check, so a link
//!   planted in the folder brings nothing in.
//!
//! Refusals are [`FsError::PolicyDenied`]. The check and the operation are
//! two steps, so this is a rule for a cooperative tool's paths, not a
//! defence against another process racing links into the folder.

use crate::fs::{FileSystem, FsError, FsResult, LocalFileSystem, Metadata};
use crate::ipc::GrepMatch;
use async_trait::async_trait;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// A [`LocalFileSystem`] limited to one folder.
#[derive(Debug, Clone)]
pub struct ConfinedFileSystem {
    /// The folder, with its links resolved.
    root: PathBuf,
    /// Names no path may have as a component.
    hidden: Vec<OsString>,
    /// The only files `write` and `edit` take, resolved; `None` for any
    /// file in the folder.
    writable: Option<Vec<PathBuf>>,
    inner: LocalFileSystem,
}

impl ConfinedFileSystem {
    /// A file system that sees `root`, which must exist, and nothing
    /// outside it.
    pub fn new(root: &Path) -> std::io::Result<Self> {
        Ok(Self {
            root: root.canonicalize()?,
            hidden: Vec::new(),
            writable: None,
            inner: LocalFileSystem::new(),
        })
    }

    /// Refuse every path that has one of `names` as a component.
    pub fn hiding(mut self, names: &[&str]) -> Self {
        self.hidden = names.iter().map(OsString::from).collect();
        self
    }

    /// Let `write` and `edit` change only `files`, given relative to the
    /// folder.
    pub fn writing_only(mut self, files: &[&str]) -> Self {
        self.writable = Some(files.iter().map(|file| self.root.join(file)).collect());
        self
    }

    /// The folder, with its links resolved.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `path` as this file system may open it for reading: resolved,
    /// inside the folder, through no link, with no hidden component. The
    /// refusal says why.
    pub fn readable(&self, path: &Path) -> Result<PathBuf, String> {
        // A link is refused wherever it points: said first, since
        // resolving follows it and would name where it leads.
        if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(format!("{} is a symbolic link", path.display()));
        }
        let resolved =
            resolve(path).ok_or_else(|| format!("{} can't be resolved", path.display()))?;
        if !resolved.starts_with(&self.root) {
            return Err(format!(
                "{} is outside {}, the only folder this agent has",
                path.display(),
                self.root.display()
            ));
        }
        let rest = resolved.strip_prefix(&self.root).unwrap_or(&resolved);
        if rest.components().any(
            |part| matches!(part, Component::Normal(name) if self.hidden.iter().any(|h| h == name)),
        ) {
            return Err(format!("{} is not this agent's to open", path.display()));
        }
        Ok(resolved)
    }

    /// [`Self::readable`], and one of the files that may be changed.
    pub fn writable(&self, path: &Path) -> Result<PathBuf, String> {
        let resolved = self.readable(path)?;
        match &self.writable {
            Some(files) if !files.contains(&resolved) => Err(format!(
                "{} may not be changed: this agent writes only {}",
                path.display(),
                files
                    .iter()
                    .map(|file| file.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            _ => Ok(resolved),
        }
    }

    /// Why `pattern` may not be globbed, if it may not: it would start
    /// the search outside the folder it is given.
    pub fn refuses_pattern(pattern: &str) -> Option<String> {
        let path = Path::new(pattern);
        let leaves = path.is_absolute()
            || path
                .components()
                .any(|part| matches!(part, Component::ParentDir));
        leaves.then(|| format!("the pattern {pattern:?} leaves the folder it searches"))
    }
}

fn denied(message: String) -> FsError {
    FsError::PolicyDenied { message }
}

/// `path` with its links resolved: all of it when it exists, else its
/// nearest existing folder resolved with the rest, which has no `..`,
/// added. `None` for a relative path, or when nothing of it exists.
fn resolve(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut rest = Vec::new();
    let mut existing = path;
    let resolved = loop {
        match existing.canonicalize() {
            Ok(real) => break real,
            Err(_) => {
                match existing.components().next_back()? {
                    Component::Normal(name) => rest.push(name),
                    // `..` under a folder that isn't there can't be
                    // resolved, and isn't guessed at.
                    _ => return None,
                }
                existing = existing.parent()?;
            }
        }
    };
    Some(
        rest.iter()
            .rev()
            .fold(resolved, |path, part| path.join(part)),
    )
}

#[async_trait]
impl FileSystem for ConfinedFileSystem {
    async fn read(&self, path: &Path, max_bytes: Option<usize>) -> FsResult<Vec<u8>> {
        let path = self.readable(path).map_err(denied)?;
        self.inner.read(&path, max_bytes).await
    }

    async fn write(&self, path: &Path, content: &[u8]) -> FsResult<usize> {
        let path = self.writable(path).map_err(denied)?;
        self.inner.write(&path, content).await
    }

    async fn edit(
        &self,
        path: &Path,
        old_string: &str,
        new_string: &str,
        all: bool,
    ) -> FsResult<usize> {
        let path = self.writable(path).map_err(denied)?;
        self.inner.edit(&path, old_string, new_string, all).await
    }

    async fn glob(&self, pattern: &str, root: &Path) -> FsResult<Vec<PathBuf>> {
        if let Some(why) = Self::refuses_pattern(pattern) {
            return Err(denied(why));
        }
        let root = self.readable(root).map_err(denied)?;
        let found = self.inner.glob(pattern, &root).await?;
        Ok(found
            .into_iter()
            .filter(|path| self.readable(path).is_ok())
            .collect())
    }

    async fn grep(
        &self,
        pattern: &str,
        root: &Path,
        include: Option<&str>,
    ) -> FsResult<Vec<GrepMatch>> {
        let root = self.readable(root).map_err(denied)?;
        let found = self.inner.grep(pattern, &root, include).await?;
        Ok(found
            .into_iter()
            .filter(|hit| self.readable(&hit.path).is_ok())
            .collect())
    }

    async fn stat(&self, path: &Path) -> FsResult<Metadata> {
        let path = self.readable(path).map_err(denied)?;
        self.inner.stat(&path).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder with a file, a hidden folder and a neighbour outside it.
    fn fixture() -> (tempfile::TempDir, PathBuf, ConfinedFileSystem) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("memory");
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join("notes/a.md"), "alpha inside").unwrap();
        std::fs::write(root.join("summary.md"), "the summary").unwrap();
        std::fs::write(root.join(".git/HEAD"), "ref: inside").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "alpha outside").unwrap();
        let fs = ConfinedFileSystem::new(&root)
            .unwrap()
            .hiding(&[".git"])
            .writing_only(&["draft.md"]);
        let root = root.canonicalize().unwrap();
        (dir, root, fs)
    }

    fn denial<T: std::fmt::Debug>(result: FsResult<T>) -> String {
        match result {
            Err(FsError::PolicyDenied { message }) => message,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    /// Reads and writes stay in the folder: a path outside it, by its
    /// name, by `..` or through a link, is refused with the reason, and so
    /// is the folder's hidden bookkeeping and any file but the writable
    /// one.
    #[tokio::test]
    async fn only_the_folder_is_read_and_only_the_named_file_written() {
        let (dir, root, fs) = fixture();
        let outside = dir.path().canonicalize().unwrap().join("secret.txt");
        assert_eq!(
            fs.read(&root.join("notes/a.md"), None).await.unwrap(),
            b"alpha inside"
        );
        assert_eq!(fs.write(&root.join("draft.md"), b"new").await.unwrap(), 3);
        assert_eq!(std::fs::read(root.join("draft.md")).unwrap(), b"new");
        assert_eq!(
            fs.edit(&root.join("draft.md"), "new", "newer", false)
                .await
                .unwrap(),
            1
        );

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("link.md")).unwrap();
            std::os::unix::fs::symlink(dir.path(), root.join("up")).unwrap();
        }
        for (path, why) in [
            (outside.clone(), "outside"),
            (root.join("../secret.txt"), "outside"),
            (root.join("notes/../../secret.txt"), "outside"),
            (PathBuf::from("/etc/hosts"), "outside"),
            (PathBuf::from("notes/a.md"), "can't be resolved"),
            (root.join(".git/HEAD"), "not this agent's"),
            (root.join("notes/.git/config"), "not this agent's"),
            #[cfg(unix)]
            (root.join("link.md"), "is a symbolic link"),
            #[cfg(unix)]
            (root.join("up/secret.txt"), "outside"),
        ] {
            let read = denial(fs.read(&path, None).await);
            assert!(read.contains(why), "read {}: {read}", path.display());
            let stat = denial(fs.stat(&path).await);
            assert!(stat.contains(why), "stat {}: {stat}", path.display());
            let write = denial(fs.write(&path, b"x").await);
            assert!(write.contains(why), "write {}: {write}", path.display());
            let edit = denial(fs.edit(&path, "alpha", "x", false).await);
            assert!(edit.contains(why), "edit {}: {edit}", path.display());
        }
        // In the folder, but not the file this agent writes.
        for path in [root.join("summary.md"), root.join("notes/new.md")] {
            let write = denial(fs.write(&path, b"x").await);
            assert!(write.contains("may not be changed"), "{write}");
            let edit = denial(fs.edit(&path, "the", "x", false).await);
            assert!(edit.contains("may not be changed"), "{edit}");
        }
        assert_eq!(std::fs::read(&outside).unwrap(), b"alpha outside");
        assert_eq!(
            std::fs::read(root.join("summary.md")).unwrap(),
            b"the summary"
        );
        assert!(!root.join("notes/new.md").exists());
    }

    /// A link in the folder to a file inside it is refused too: a link is
    /// never followed, wherever it points.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_link_is_never_followed() {
        let (_dir, root, fs) = fixture();
        std::os::unix::fs::symlink(root.join("summary.md"), root.join("alias.md")).unwrap();
        let read = denial(fs.read(&root.join("alias.md"), None).await);
        assert!(read.contains("symbolic link"), "{read}");
    }

    /// Searches start in the folder and bring back only what is in it: no
    /// root outside, no pattern that climbs out, and nothing a link in
    /// the folder points to.
    #[tokio::test]
    async fn searches_stay_in_the_folder() {
        let (dir, root, fs) = fixture();
        #[cfg(unix)]
        {
            let outside = dir.path().canonicalize().unwrap().join("secret.txt");
            std::os::unix::fs::symlink(outside, root.join("notes/link.md")).unwrap();
        }
        let names = |paths: Vec<PathBuf>| -> Vec<String> {
            paths
                .iter()
                .map(|path| path.strip_prefix(&root).unwrap().display().to_string())
                .collect()
        };
        let found = fs.glob("**/*.md", &root).await.unwrap();
        assert_eq!(names(found), ["notes/a.md", "summary.md"]);
        let hits = fs.grep("alpha", &root, None).await.unwrap();
        let hit_in: Vec<PathBuf> = hits.into_iter().map(|hit| hit.path).collect();
        assert_eq!(names(hit_in), ["notes/a.md"], "not the link's target");

        for pattern in ["/etc/*", "../*", "notes/../../*.txt"] {
            let why = denial(fs.glob(pattern, &root).await);
            assert!(why.contains("leaves the folder"), "{pattern}: {why}");
        }
        let parent = dir.path().canonicalize().unwrap();
        assert!(denial(fs.glob("*.txt", &parent).await).contains("outside"));
        assert!(denial(fs.grep("alpha", &parent, None).await).contains("outside"));
        let hidden = denial(fs.grep("ref", &root.join(".git"), None).await);
        assert!(hidden.contains("not this agent's"), "{hidden}");
    }
}
