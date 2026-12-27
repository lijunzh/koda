//! Where a project's agents and skills really are.
//!
//! `.koda/agents` and `.koda/skills` decide what the next thread runs, so they
//! are kept from commands, and a file tool asks before it writes there. Either
//! can be a link, or be reached through one, and the kernel sees only where a
//! path leads: closing the name alone would leave the folder open.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use crate::defaults::PROTECTED_PROJECT_SUBDIRS;

/// More links than any path the system opens goes through (macOS allows 32,
/// Linux 40), so a loop ends.
const MOST_LINKS: usize = 40;

/// What has to stay as it is for the protected folders of the project at `root`
/// to stay theirs: each folder's own path, every link on the way from there,
/// and the folder at the end, which may be missing, as may the one a link leads
/// to first. `root` is resolved already.
pub fn protected_paths(root: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for rel in PROTECTED_PROJECT_SUBDIRS {
        for path in std::iter::once(root.join(rel)).chain(followed(root, Path::new(rel))) {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    paths
}

/// The links that `rel` in `root` leads through, and then where it ends, each
/// spelled as it is on the disk.
fn followed(root: &Path, rel: &Path) -> Vec<PathBuf> {
    let parts = |path: &Path| -> Vec<OsString> {
        let part = |c: Component| match c {
            Component::CurDir => None,
            other => Some(other.as_os_str().to_owned()),
        };
        // The next one last, to be taken from the end.
        path.components().rev().filter_map(part).collect()
    };
    let mut found = Vec::new();
    let mut at = root.to_path_buf();
    let mut left = parts(rel);
    while let Some(part) = left.pop() {
        if part == ".." {
            at.pop();
            continue;
        }
        // From the start again for an absolute path, whose first part is `/`.
        let next = at.join(&part);
        match std::fs::read_link(&next) {
            Ok(target) if found.len() < MOST_LINKS => {
                found.push(at.join(name_on_disk(&at, &next).unwrap_or(part)));
                left.extend(parts(&target));
            }
            Ok(_) => return found,
            Err(_) => match next.canonicalize() {
                Ok(real) => at = real,
                Err(_) => {
                    // What a link leads to isn't there: who makes the first
                    // folder of it decides where the rest is.
                    if !found.is_empty() && at.exists() {
                        found.push(next.clone());
                    }
                    at = next;
                }
            },
        }
    }
    found.push(at);
    found
}

/// The name of the link `path` as its folder `dir` lists it: on a disk that
/// takes `Shared` for `shared`, the kernel goes by the second.
#[cfg(unix)]
fn name_on_disk(dir: &Path, path: &Path) -> Option<OsString> {
    use std::os::unix::fs::{DirEntryExt as _, MetadataExt as _};
    let wanted = std::fs::symlink_metadata(path).ok()?.ino();
    let mut same = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| entry.ino() == wanted)
        .map(|entry| entry.file_name())
        .collect::<Vec<_>>();
    // A link can have a second name of its own; the one asked for wins.
    let own = same
        .iter()
        .position(|name| Some(name.as_os_str()) == path.file_name());
    (!same.is_empty()).then(|| same.swap_remove(own.unwrap_or(0)))
}

#[cfg(not(unix))]
fn name_on_disk(_: &Path, _: &Path) -> Option<OsString> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn project() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join(".koda")).unwrap();
        (dir, root)
    }

    #[test]
    fn an_ordinary_or_missing_folder_is_only_itself() {
        let (_dir, root) = project();
        std::fs::create_dir(root.join(".koda/agents")).unwrap();
        let own = [root.join(".koda/agents"), root.join(".koda/skills")];
        assert_eq!(protected_paths(&root), own);
    }

    #[test]
    fn every_link_on_the_way_counts() {
        let (_dir, root) = project();
        std::fs::create_dir_all(root.join("v1/agents")).unwrap();
        symlink("v1", root.join("current")).unwrap();
        symlink("../current/agents", root.join(".koda/agents")).unwrap();
        // An absolute link, to a folder that isn't there.
        symlink(root.join("none/skills"), root.join(".koda/skills")).unwrap();
        let paths = protected_paths(&root);
        for expected in [
            ".koda/agents",
            "current",
            "v1/agents",
            ".koda/skills",
            "none",
            "none/skills",
        ] {
            assert!(
                paths.contains(&root.join(expected)),
                "{expected}: {paths:?}"
            );
        }
        assert_eq!(paths.len(), 6, "{paths:?}");
    }

    #[test]
    fn a_loop_ends() {
        let (_dir, root) = project();
        symlink("skills", root.join(".koda/agents")).unwrap();
        symlink("agents", root.join(".koda/skills")).unwrap();
        let own = [root.join(".koda/agents"), root.join(".koda/skills")];
        assert_eq!(protected_paths(&root), own);
    }

    /// On a disk that ignores case, as the Mac's does.
    #[test]
    fn a_link_in_another_case_is_spelled_as_on_the_disk() {
        let (_dir, root) = project();
        std::fs::create_dir_all(root.join("v1/agents")).unwrap();
        symlink("v1", root.join("current")).unwrap();
        if !root.join("CURRENT").exists() {
            return;
        }
        symlink("../CURRENT/Agents", root.join(".koda/agents")).unwrap();
        let paths = protected_paths(&root);
        assert!(paths.contains(&root.join("current")), "{paths:?}");
        assert!(paths.contains(&root.join("v1/agents")), "{paths:?}");
    }
}
