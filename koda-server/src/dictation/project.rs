//! What may be named when someone speaks about a folder: its project, the branch, the
//! project's parts and its files. They go to the program that turns speech into text,
//! on this computer, so that it writes them as they are spelled.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt as _;

/// How long git and the database have. Someone is about to speak.
pub(super) const WAIT: Duration = Duration::from_secs(1);
/// The most that is read of a list of files.
const MOST_BYTES: u64 = 4 * 1024 * 1024;
/// The most parts and files of a project.
const MOST_PARTS: usize = 300;
const MOST_FILES: usize = 20_000;
/// The files that say what a folder of a project is a part of its own.
const PART_OF: [&str; 4] = ["Cargo.toml", "package.json", "pyproject.toml", "go.mod"];

#[derive(Debug, Default, PartialEq)]
pub(super) struct Names {
    /// The project's name and its parts', in this order.
    pub own: Vec<String>,
    /// The branch that is checked out.
    pub branch: Option<String>,
    /// Its files', without their folders.
    pub files: Vec<String>,
}

impl Names {
    /// With the name of the project in Koda, if it is in one: behind the folder's, before
    /// its parts'.
    pub(super) fn of_project(mut self, name: Option<String>) -> Self {
        if let Some(name) = name.filter(|name| !self.own.contains(name)) {
            self.own.insert(self.own.len().min(1), name);
        }
        self
    }
}

/// The names of the project that `folder` is in. What git doesn't tell in time is
/// left out.
pub(super) async fn names(folder: &Path) -> Names {
    names_within(folder, WAIT).await
}

async fn names_within(folder: &Path, wait: Duration) -> Names {
    let about = [
        "rev-parse",
        "--show-toplevel",
        "--path-format=absolute",
        "--git-common-dir",
    ];
    let about = git(folder, wait, &about);
    let branch = git(
        folder,
        wait,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
    );
    let files = git(folder, wait, &["ls-files", "-z", "--full-name", ":/"]);
    let (about, branch, files) = tokio::join!(about, branch, files);
    named(
        folder,
        &about.unwrap_or_default(),
        &branch.unwrap_or_default(),
        &files.unwrap_or_default(),
    )
}

async fn git(folder: &Path, wait: Duration, args: &[&str]) -> Option<String> {
    let asked = async {
        let operation = koda_git::Operation::Metadata;
        let mut git = koda_git::tokio_command(folder, operation)
            .await?
            .args(args)
            // Someone is about to speak: nothing is fetched for this.
            .env("GIT_NO_LAZY_FETCH", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut told = Vec::new();
        if let Some(out) = git.stdout.take() {
            out.take(MOST_BYTES).read_to_end(&mut told).await?;
        }
        // Of more than that, the last name may be half of one; git isn't waited for.
        if told.len() as u64 == MOST_BYTES {
            let end = told.iter().rposition(|byte| *byte == 0).unwrap_or(0);
            told.truncate(end);
            return std::io::Result::Ok(Some(told));
        }
        Ok(git.wait().await?.success().then_some(told))
    };
    let told = tokio::time::timeout(wait, asked).await.ok()?.ok()??;
    Some(String::from_utf8_lossy(&told).into_owned())
}

fn named(folder: &Path, about: &str, branch: &str, files: &str) -> Names {
    let mut lines = about.lines();
    let top = lines.next().map_or(folder.to_path_buf(), PathBuf::from);
    // A worktree has a name of its own; its project's is the main checkout's.
    let main = lines
        .next()
        .map(Path::new)
        .filter(|git| git.file_name().is_some_and(|name| name == ".git"))
        .and_then(|git| git.parent().map(Path::to_path_buf));
    let last = |path: &Path| Some(path.file_name()?.to_str()?.to_owned());

    let paths: Vec<&Path> = files.split('\0').map(Path::new).collect();
    let mut parts: Vec<&Path> = paths
        .iter()
        .filter(|path| PART_OF.iter().any(|name| path.ends_with(name)))
        .filter_map(|path| path.parent().filter(|folder| folder.file_name().is_some()))
        .collect();
    // Those nearer to the top first.
    parts.sort_by_key(|part| (part.components().count(), *part));

    let mut seen = BTreeSet::new();
    let own = last(&main.unwrap_or(top))
        .into_iter()
        .chain(parts.into_iter().filter_map(last).take(MOST_PARTS))
        .filter(|name| !name.is_empty() && seen.insert(name.clone()))
        .collect();
    let files: BTreeSet<String> = paths.into_iter().filter_map(last).collect();
    Names {
        own,
        branch: branch.lines().next().map(str::to_owned),
        files: files.into_iter().take(MOST_FILES).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kodas_project_is_named_behind_the_folder_and_before_its_parts() {
        let of = |own: &[&str], name: Option<&str>| {
            let own = own.iter().map(|&one| one.to_owned()).collect();
            let names = Names {
                own,
                ..Names::default()
            };
            names.of_project(name.map(str::to_owned)).own
        };
        let parts = ["week", "week-core", "week-tui"];
        let with = ["week", "Zorbly", "week-core", "week-tui"];
        assert_eq!(of(&parts, Some("Zorbly")), with);
        assert_eq!(of(&parts, Some("week-tui")), parts);
        assert_eq!(of(&parts, None), parts);
        assert_eq!(of(&[], Some("Zorbly")), ["Zorbly"]);
    }

    #[test]
    fn a_project_is_named_first_and_then_its_parts() {
        let files = [
            "README.md",
            "Cargo.toml",
            "apps/desktop/package.json",
            "week-core/Cargo.toml",
            "week-core/src/main.rs",
            "week-tui/Cargo.toml",
            "week-tui/src/main.rs",
        ];
        let told = |about: &str, branch: &str| {
            named(
                Path::new("/code/week/src"),
                about,
                branch,
                &files.join("\0"),
            )
        };
        let names = told("/code/week\n/code/week/.git\n", "feat/month-view\n");
        assert_eq!(names.branch.as_deref(), Some("feat/month-view"));
        let own = ["week", "week-core", "week-tui", "desktop"];
        assert_eq!(names.own, own);
        let bare = ["Cargo.toml", "README.md", "main.rs", "package.json"];
        assert_eq!(names.files, bare, "each once");

        // In a worktree, the project is still called as its main checkout is.
        let names = told("/worktrees/quick-fox\n/code/week/.git\n", "");
        assert_eq!(names.own[..2], ["week", "week-core"]);
        // Without git, the folder is all there is.
        let names = named(Path::new("/code/notes"), "", "", "");
        assert_eq!(
            names,
            Names {
                own: vec!["notes".into()],
                branch: None,
                files: Vec::new()
            }
        );
    }

    #[tokio::test]
    async fn git_is_asked_from_any_folder_of_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("weather");
        let part = top.join("sky-map");
        std::fs::create_dir_all(&part).unwrap();
        std::fs::write(part.join("package.json"), "{}").unwrap();
        std::fs::write(top.join("clouds.ts"), "").unwrap();
        std::fs::write(top.join("not-added.ts"), "").unwrap();
        for args in [
            &["init", "-q", "-b", "rain"][..],
            &["add", "clouds.ts", "sky-map"],
        ] {
            let git = std::process::Command::new("git")
                .args(args)
                .current_dir(&top)
                .status();
            assert!(git.unwrap().success());
        }
        // Git may take its time on a busy machine.
        let names = names_within(&part, Duration::from_secs(30)).await;
        assert_eq!(names.own, ["weather", "sky-map"]);
        assert_eq!(names.branch.as_deref(), Some("rain"));
        assert_eq!(names.files, ["clouds.ts", "package.json"]);
    }
}
