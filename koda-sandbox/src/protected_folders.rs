//! Where a project's agents and skills really are.
//!
//! `.koda/agents` and `.koda/skills` decide what the next thread runs, so they
//! are kept from commands, and a file tool asks before it writes there. Either
//! can be a link, or be reached through one, and the kernel sees only where a
//! path leads: closing the name alone would leave the folder open. The same
//! goes for Koda's own `config.toml` (`linked_configs`).

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use crate::defaults::PROTECTED_PROJECT_SUBDIRS;

/// More links than any path the system opens goes through (macOS allows 32,
/// Linux 40), so a loop ends.
const MOST_LINKS: usize = 40;

/// What nobody but the person changes, for the protected folders of the project
/// at `root` to stay theirs: each folder's own path, every link on the way from
/// there, and the folder at the end, which may be missing, as may the one a link
/// leads to first. `root` is resolved already.
pub fn protected_paths(root: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for rel in PROTECTED_PROJECT_SUBDIRS {
        for path in std::iter::once(root.join(rel)).chain(Way::from(root, rel).closed) {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    paths
}

/// [`protected_paths`] of `root` as far as links are on the way, for a folder
/// that may be written beside the project, such as the notes vault.
pub fn linked_paths(root: &Path) -> Vec<PathBuf> {
    let ways = PROTECTED_PROJECT_SUBDIRS
        .iter()
        .map(|rel| Way::from(root, rel));
    ways.filter(|way| way.shut || !way.passed.is_empty())
        .flat_map(|way| way.closed)
        .collect()
}

/// The links on the way to `path`, which is absolute.
pub fn links_to(path: &Path) -> Vec<PathBuf> {
    let root = Path::new("/");
    let mut way = Way::from(root, path.strip_prefix(root).unwrap_or(path));
    way.closed.retain(|path| path.is_symlink());
    way.closed
}

/// The folders that hold a link on the way, or that one only passes through, as
/// `x` in `../x/../shared`. Another folder in the place of one would lead
/// elsewhere, and a shut one hides its link, so they stay as they are; what is
/// in them is free. None where nothing is a link.
#[cfg(target_os = "macos")]
pub(crate) fn passed_folders(root: &Path) -> Vec<PathBuf> {
    PROTECTED_PROJECT_SUBDIRS
        .iter()
        .flat_map(|rel| Way::from(root, rel).passed)
        .collect()
}

/// Koda's own folder and `config.toml` where a link leads to them, as in a
/// repository of dotfiles: whoever writes the file at the end decides what the
/// next thread runs outside the sandbox. A thread that works there may write
/// everything else.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct LinkedConfig {
    /// The links on the way, and the file at the end.
    pub closed: Vec<PathBuf>,
    /// The folders those links are in or lead through.
    pub passed: Vec<PathBuf>,
    /// Koda's folder, if that is behind a link: closed as well, its worktrees
    /// apart.
    pub folder: Option<PathBuf>,
}

/// [`LinkedConfig`] of each config folder ([`crate::defaults::config_folders`])
/// that has a link on the way.
pub(crate) fn linked_configs(home: &str) -> Vec<LinkedConfig> {
    let home = Path::new(home);
    let real_home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    crate::defaults::config_folders(&home.to_string_lossy())
        .into_iter()
        .filter_map(|config| {
            let (start, rel) = match config.strip_prefix(home) {
                Ok(rel) => (real_home.clone(), rel.to_path_buf()),
                Err(_) => (PathBuf::from("/"), config),
            };
            let koda = rel.join(crate::defaults::KODA_CONFIG_SUBDIR);
            let linked = |way: &Way| way.shut || !way.passed.is_empty();
            let folder = Way::from(&start, &koda);
            let file = Way::from(&start, koda.join("config.toml"));
            linked(&file).then(|| LinkedConfig {
                folder: folder.closed.last().filter(|_| linked(&folder)).cloned(),
                closed: file.closed,
                passed: file.passed,
            })
        })
        .collect()
}

/// The way to a protected folder, link by link.
#[derive(Default)]
struct Way {
    /// The links on it, and where it ends.
    closed: Vec<PathBuf>,
    /// The folders its links are in, and those it enters and leaves again.
    passed: Vec<PathBuf>,
    /// It ends at a folder that can't be looked into.
    shut: bool,
}

impl Way {
    fn from(root: &Path, rel: impl AsRef<Path>) -> Self {
        let parts = |path: &Path| -> Vec<OsString> {
            let part = |c: Component| match c {
                Component::CurDir => None,
                other => Some(other.as_os_str().to_owned()),
            };
            // The next one last, to be taken from the end.
            path.components().rev().filter_map(part).collect()
        };
        let mut way = Self::default();
        let mut at = root.to_path_buf();
        let mut left = parts(rel.as_ref());
        while let Some(part) = left.pop() {
            if part == ".." {
                way.passed.push(at.clone());
                at.pop();
                continue;
            }
            // From the start again for an absolute path, whose first part is `/`.
            let next = at.join(&part);
            let link = std::fs::read_link(&next);
            let real = next.canonicalize();
            let refused = |e: &std::io::Error| e.kind() == std::io::ErrorKind::PermissionDenied;
            if link.as_ref().is_err_and(refused)
                || (link.is_err() && real.as_ref().is_err_and(refused))
            {
                // Someone shut it, and where it leads can't be told: all of it
                // stays as it is, shut included.
                way.shut = true;
                break;
            }
            if let Ok(target) = link {
                way.passed.push(at.clone());
                way.closed.push(next);
                if way.closed.len() > MOST_LINKS {
                    return way;
                }
                left.extend(parts(&target));
            } else if let Ok(real) = real
                && (left.is_empty() || real.is_dir())
            {
                at = as_the_kernel_names(real);
            } else {
                // What a link leads to isn't there, or a file is in its place:
                // who makes the first folder of it decides where the rest is.
                if !way.closed.is_empty() && at.exists() {
                    way.closed.push(next.clone());
                }
                at = next;
            }
        }
        way.closed.push(at);
        way
    }
}

/// `path` without the name of the Mac's data volume in front, under which
/// everything a person has can be reached, too. The sandbox never sees it.
fn as_the_kernel_names(path: PathBuf) -> PathBuf {
    match path.strip_prefix("/System/Volumes/Data") {
        Ok(rest) if cfg!(target_os = "macos") => Path::new("/").join(rest),
        _ => path,
    }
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
    fn a_file_in_the_place_of_a_folder_is_closed() {
        let (_dir, root) = project();
        std::fs::write(root.join("shared"), "").unwrap();
        symlink("../shared/agents", root.join(".koda/agents")).unwrap();
        let paths = protected_paths(&root);
        assert!(paths.contains(&root.join("shared")), "{paths:?}");
    }

    #[test]
    fn a_shut_folder_is_closed_whole() {
        use std::os::unix::fs::PermissionsExt as _;
        let (_dir, root) = project();
        symlink("../shared/agents", root.join(".koda/agents")).unwrap();
        let mode = |mode| {
            let mode = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(root.join(".koda"), mode).unwrap();
        };
        mode(0o000);
        // Root looks into any folder.
        let shut = root.join(".koda/agents").read_link().is_err();
        let paths = protected_paths(&root);
        mode(0o755);
        assert!(!shut || paths.contains(&root.join(".koda")), "{paths:?}");
    }

    /// `~/.config/koda` or `config.toml` as links into a folder of dotfiles.
    #[test]
    fn a_linked_config_is_known_with_every_link() {
        let (_dir, home) = project();
        let config = home.join(".config/koda");
        let dotfiles = home.join("dotfiles");
        std::fs::create_dir_all(dotfiles.join("v1/koda")).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("config.toml"), "").unwrap();
        let linked = || {
            let mut linked = linked_configs(&home.to_string_lossy());
            linked.retain(|l| l.closed.iter().any(|p| p.starts_with(&home)));
            linked.pop()
        };
        assert_eq!(linked(), None);

        std::fs::remove_file(config.join("config.toml")).unwrap();
        symlink("v1", dotfiles.join("current")).unwrap();
        let through = dotfiles.join("current/koda/config.toml");
        symlink(through, config.join("config.toml")).unwrap();
        let found = linked().unwrap();
        assert_eq!(found.folder, None);
        for path in ["current", "v1/koda/config.toml"] {
            assert!(found.closed.contains(&dotfiles.join(path)), "{found:?}");
        }
        assert!(found.passed.contains(&dotfiles), "{found:?}");

        std::fs::remove_dir_all(&config).unwrap();
        symlink("../dotfiles/v1/koda", &config).unwrap();
        let found = linked().unwrap();
        assert_eq!(found.folder, Some(dotfiles.join("v1/koda")));
        assert!(found.closed.contains(&config), "{found:?}");
        assert!(found.closed.contains(&dotfiles.join("v1/koda/config.toml")));
    }

    #[test]
    fn a_loop_ends() {
        let (_dir, root) = project();
        symlink("skills", root.join(".koda/agents")).unwrap();
        symlink("agents", root.join(".koda/skills")).unwrap();
        let own = [root.join(".koda/agents"), root.join(".koda/skills")];
        assert_eq!(protected_paths(&root), own);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_data_volume_is_not_named_and_a_detour_is_known() {
        let (_dir, root) = project();
        std::fs::create_dir_all(root.join("shared/agents")).unwrap();
        std::fs::create_dir(root.join("x")).unwrap();
        let data = Path::new("/System/Volumes/Data").join(root.strip_prefix("/").unwrap());
        symlink(data.join("shared/agents"), root.join(".koda/agents")).unwrap();
        symlink("../x/../shared/skills", root.join(".koda/skills")).unwrap();
        let paths = protected_paths(&root);
        for expected in ["shared/agents", "shared/skills"] {
            assert!(
                paths.contains(&root.join(expected)),
                "{expected}: {paths:?}"
            );
        }
        assert!(passed_folders(&root).contains(&root.join("x")));
        assert!(!paths.contains(&root.join("x")), "{paths:?}");
    }
}
