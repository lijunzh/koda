//! The folders that are closed to a thread, and what holds them closed.
//!
//! **Who decides.** The user's `config.toml` lists private folders
//! (`[folder_access]`), closed to every thread; a project can open one, or
//! close more, for its own threads. No tool changes either. Codex keeps such a
//! list in a named permission profile that a thread runs under; here the
//! project is that unit, so its threads need no second name for the same thing.
//!
//! **What holds them.** The kernel's sandbox: for commands, for `Write` and
//! `Edit`, for searches, and for a command the user let out of the sandbox
//! ([`koda_sandbox::outside`]). `Read` runs in Koda's own process and asks the
//! system which file it has opened before it reads it ([`Closed::read`]), so a
//! link put in its place meanwhile gives nothing away. [`Closed::refuses`] comes
//! before all of them, to say why.
//!
//! **What goes with a closed folder.** The `.git` of the repository it is in,
//! which holds every version of its files, and the same folder in the
//! repository's other worktrees. And Koda's own folder but for what commands
//! use there: backups of its database, its logs and the prompts typed in other
//! threads can quote what is closed.
//!
//! **What this doesn't hold:** MCP servers, which run as the user; copies of a
//! file elsewhere, a hard link among them; what a thread has read already; and
//! a background command started while a folder was still open.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result};
use async_trait::async_trait;
pub use koda_config::FolderAccess;
use koda_sandbox::{FsPolicy, SandboxPolicy};
use path_clean::PathClean as _;
use serde::{Deserialize, Serialize};

/// Which folders are open and closed to a thread, by path: absolute, resolved
/// paths, each for all that is below it until the next one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FolderRules {
    rules: BTreeMap<PathBuf, FolderAccess>,
    /// Links that lead to one of the paths, as the user named it.
    #[serde(skip)]
    links: Vec<PathBuf>,
}

/// Says which folders are closed to a thread, as it is now: asked anew for each
/// call, so that a change holds from the next one on. An error closes
/// everything: the call isn't run.
#[async_trait]
pub trait FolderAccessSource: Send + Sync {
    /// The thread's rules.
    async fn rules(&self) -> Result<FolderRules>;
}

impl FolderRules {
    /// The user's list with a project's over it. The project's word counts for a
    /// path both name, except that what the user closed for good (`deny`) stays
    /// closed, with all that is in it.
    ///
    /// # Errors
    ///
    /// A path that isn't absolute, or that can't be looked at.
    pub fn new(
        everywhere: &BTreeMap<String, FolderAccess>,
        project: &BTreeMap<String, FolderAccess>,
    ) -> Result<Self> {
        let mut links = Vec::new();
        let mut rules = by_place(everywhere, &mut links)?;
        for (path, access) in by_place(project, &mut links)? {
            let at = rules.entry(path).or_insert(access);
            if *at != FolderAccess::Deny {
                *at = access;
            }
        }
        let denied: Vec<PathBuf> = rules
            .iter()
            .filter(|(_, access)| **access == FolderAccess::Deny)
            .map(|(path, _)| path.clone())
            .collect();
        rules.retain(|path, _| {
            let within = |denied: &PathBuf| path != denied && path.starts_with(denied);
            !denied.iter().any(within)
        });
        Ok(Self { rules, links })
    }

    /// Whether `path`, resolved, is closed.
    fn closes(&self, path: &Path) -> bool {
        let mut above = path.ancestors();
        let nearest = above.find_map(|folder| self.rules.get(folder));
        nearest.is_some_and(|access| *access != FolderAccess::Open)
    }

    /// Whether any folder is closed.
    pub fn closes_any(&self) -> bool {
        self.rules
            .values()
            .any(|access| *access != FolderAccess::Open)
    }

    /// Whether these rules close every folder that `other` closes: a thread that
    /// ran under them has read nothing `other`'s mustn't.
    pub fn close_all_of(&self, other: &Self) -> bool {
        // What is closed changes only where one of the two has a rule.
        let borders = self.rules.keys().chain(other.rules.keys());
        borders
            .into_iter()
            .all(|path| self.closes(path) || !other.closes(path))
    }

    /// The rules that close what both these and `other` close: of a thread
    /// that ran under the one and then the other.
    pub fn both(&self, other: &Self) -> Self {
        let borders = self.rules.keys().chain(other.rules.keys());
        let rule = |path: &PathBuf| match self.closes(path) && other.closes(path) {
            true => FolderAccess::Ask,
            false => FolderAccess::Open,
        };
        Self {
            rules: borders.map(|path| (path.clone(), rule(path))).collect(),
            links: Vec::new(),
        }
    }

    /// The closed files and folders that aren't there.
    pub fn missing(&self) -> impl Iterator<Item = &Path> {
        let there = |path: &&PathBuf| !path.exists();
        self.closed().filter(there).map(PathBuf::as_path)
    }

    fn closed(&self) -> impl Iterator<Item = &PathBuf> {
        let closed = |(_, access): &(&PathBuf, &FolderAccess)| **access != FolderAccess::Open;
        self.rules.iter().filter(closed).map(|(path, _)| path)
    }

    fn open(&self) -> impl Iterator<Item = &PathBuf> {
        let open = |(_, access): &(&PathBuf, &FolderAccess)| **access == FolderAccess::Open;
        self.rules.iter().filter(open).map(|(path, _)| path)
    }
}

/// One list's rules by where its paths lead, and to `links` the links on the
/// way. Of two names for one folder the stricter counts.
fn by_place(
    list: &BTreeMap<String, FolderAccess>,
    links: &mut Vec<PathBuf>,
) -> Result<BTreeMap<PathBuf, FolderAccess>> {
    let mut rules = BTreeMap::new();
    for (path, access) in list {
        let named = as_named(path)?;
        links.extend(koda_sandbox::protected_folders::links_to(&named));
        let at = rules.entry(resolved(&named)?).or_insert(*access);
        *at = (*at).max(*access);
    }
    Ok(rules)
}

/// `path` as the user wrote it, with the home folder for a `~`.
fn as_named(path: &str) -> Result<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    let named = match path.strip_prefix("~/") {
        Some(rest) => home().map(|home| home.join(rest)),
        None if path == "~" => home(),
        None => Some(PathBuf::from(path)),
    };
    let named = named.filter(|path| path.is_absolute()).with_context(|| {
        format!("folder_access: {path:?} must start with / or ~/, for a folder or a file")
    })?;
    anyhow::ensure!(
        !path.contains(['*', '?']),
        "folder_access: {path:?} has a pattern in it; name a folder or a file"
    );
    let named = named.clean();
    anyhow::ensure!(
        named.parent().is_some(),
        "folder_access: {path:?} is the whole disk"
    );
    Ok(named)
}

/// `path` as the kernel names it: links resolved as far as it exists, the rest
/// added.
///
/// # Errors
///
/// A folder on the way that can't be looked into: what it hides can't be told.
fn resolved(path: &Path) -> Result<PathBuf> {
    let mut rest = Vec::new();
    let mut existing = path;
    let mut real = loop {
        match existing.canonicalize() {
            Ok(real) => break real,
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                anyhow::bail!("couldn't look at {}: {e}", existing.display())
            }
            Err(_) => match (existing.file_name(), existing.parent()) {
                (Some(name), Some(parent)) => {
                    rest.push(name.to_os_string());
                    existing = parent;
                }
                _ => break existing.to_path_buf(),
            },
        }
    };
    if cfg!(target_os = "macos")
        && let Ok(below) = real.strip_prefix("/System/Volumes/Data")
    {
        real = Path::new("/").join(below);
    }
    real.extend(rest.iter().rev());
    Ok(real)
}

/// A closed folder's place on the disk, whatever name it is reached by.
#[cfg(unix)]
type Place = (u64, u64);

#[cfg(unix)]
fn place(path: &Path) -> Option<Place> {
    use std::os::unix::fs::MetadataExt as _;
    let found = path.metadata().ok()?;
    Some((found.dev(), found.ino()))
}

/// What is closed to a thread, worked out for one call.
#[derive(Debug, Clone, Default)]
pub struct Closed {
    /// In the sandbox's words.
    fs: FsPolicy,
    /// Koda's settings and what else decides what a thread may do, which stay as
    /// they are: the list itself is among them.
    settings: Vec<PathBuf>,
    /// Links that lead to a closed folder, which stay as they are: another in
    /// the place of one would have the next call close something else.
    links: Vec<PathBuf>,
    #[cfg(unix)]
    places: Vec<(Place, PathBuf)>,
}

impl Closed {
    /// What `rules` close, with what goes with it, for a thread whose Koda
    /// folder is `koda_home`. `None` when nothing is closed.
    ///
    /// # Errors
    ///
    /// Something about a closed folder can't be told, such as where its
    /// repository is: then nothing can be let through.
    pub fn by(rules: &FolderRules, koda_home: Option<&Path>) -> Result<Option<Self>> {
        if !rules.closes_any() {
            return Ok(None);
        }
        let mut closed: Vec<PathBuf> = rules.closed().cloned().collect();
        let mut open: Vec<PathBuf> = rules.open().cloned().collect();
        let mut git = Vec::new();
        for folder in rules.closed() {
            let Some(repository) = Repository::holding(folder)? else {
                continue;
            };
            let inside = |path: &PathBuf| {
                let below = path.strip_prefix(&repository.top).ok();
                below
                    .filter(|_| path.starts_with(folder))
                    .map(Path::to_path_buf)
            };
            for worktree in &repository.worktrees {
                closed.extend(
                    rules
                        .closed()
                        .filter_map(inside)
                        .map(|p| join(worktree, &p)),
                );
                open.extend(rules.open().filter_map(inside).map(|p| join(worktree, &p)));
            }
            git.extend(repository.git);
        }
        closed.extend(git);
        let mut settings = Vec::new();
        if let Some(home) = koda_home {
            let home = resolved(home)?;
            for name in USED_IN_KODA_HOME.iter().filter(|name| **name != WORKTREES) {
                // By where it leads, too: `config.toml` may be a link.
                settings.extend([home.join(name), resolved(&home.join(name))?]);
            }
            settings.dedup();
            open.extend(USED_IN_KODA_HOME.map(|name| home.join(name)));
            closed.push(home);
        }
        for list in [&mut closed, &mut open] {
            list.sort();
            list.dedup();
        }
        Ok(Some(Self {
            #[cfg(unix)]
            places: closed
                .iter()
                .filter_map(|path| Some((place(path)?, path.clone())))
                .collect(),
            fs: FsPolicy {
                deny_read: closed.into_iter().map(Into::into).collect(),
                allow_read_within_deny: open.into_iter().map(Into::into).collect(),
                ..Default::default()
            },
            links: rules.links.clone(),
            settings,
        }))
    }

    /// `policy` with these folders closed, for a command, a search or a write.
    ///
    /// # Errors
    ///
    /// On Linux, where a closed folder is reached through a link that a command
    /// could replace: a mount follows the link and doesn't hold it.
    pub fn close_in(&self, policy: &SandboxPolicy) -> Result<SandboxPolicy> {
        let mut policy = policy.clone();
        let fs = &mut policy.fs;
        fs.deny_read.extend(self.fs.deny_read.iter().cloned());
        fs.allow_read_within_deny
            .extend(self.fs.allow_read_within_deny.iter().cloned());
        if cfg!(target_os = "linux") {
            let writable = |link: &&PathBuf| {
                let roots = fs.allow_write.iter().map(|root| root.as_path());
                roots
                    .chain([Path::new("/tmp")])
                    .any(|root| link.starts_with(root))
            };
            if let Some(link) = self.links.iter().find(writable) {
                anyhow::bail!(
                    "A closed folder is reached through the link {}, which on Linux nothing keeps \
                     a command from changing. In folder_access, name the folder it leads to.",
                    link.display()
                );
            }
        } else {
            let links = self.links.iter().cloned().map(Into::into);
            fs.deny_write_within_allow.extend(links);
        }
        // Writable in a thread on the folder that holds them. A mount needs
        // something to cover.
        let there = |path: &&PathBuf| !cfg!(target_os = "linux") || path.exists();
        let settings = self.settings.iter().filter(there).cloned();
        fs.deny_write_within_allow.extend(settings.map(Into::into));
        Ok(policy)
    }

    /// Whether `path`, as given or by where it leads, is closed. One that can't
    /// be looked at counts as closed.
    pub fn closes(&self, path: &Path) -> bool {
        let Ok(real) = resolved(path) else {
            return true;
        };
        self.fs.closes(path) || self.fs.closes(&real) || self.is_a_closed_place(&real)
    }

    /// Whether `real` is in a closed folder by a name that isn't its usual one,
    /// as on a disk that is mounted twice.
    fn is_a_closed_place(&self, real: &Path) -> bool {
        #[cfg(unix)]
        for folder in real.ancestors() {
            let Some(at) = place(folder) else { continue };
            if let Some((_, closed)) = self.places.iter().find(|(place, _)| *place == at) {
                let rest = real.strip_prefix(folder).unwrap_or(Path::new(""));
                return self.fs.closes(&join(closed, rest));
            }
        }
        #[cfg(not(unix))]
        let _ = real;
        false
    }

    /// Why the model may not use `path`, relative to `project_root` or absolute;
    /// `None` when it may.
    pub fn refuses(&self, project_root: &Path, path: &str) -> Option<String> {
        let path = crate::tools::resolve_path_unrestricted(project_root, path);
        self.closes(&path)
            .then(|| format!("{} {CLOSED}", path.display()))
    }

    /// Why the model may not change `path`: what is closed, and Koda's settings,
    /// also with a yes. In Auto a second model may give that, which text the
    /// model has read could talk into opening a folder.
    pub fn refuses_change(&self, project_root: &Path, path: &str) -> Option<String> {
        if let Some(refused) = self.refuses(project_root, path) {
            return Some(refused);
        }
        let path = crate::tools::resolve_path_unrestricted(project_root, path);
        let real = resolved(&path).ok();
        let held = |path: &Path| {
            self.settings
                .iter()
                .any(|setting| path.starts_with(setting))
        };
        (held(&path) || real.as_deref().is_none_or(held)).then(|| {
            format!(
                "{} is one of Koda's settings, which only the user changes while folders are \
                 closed to this thread. Tell them what to change.",
                path.display()
            )
        })
    }

    /// Whether the history of the repository `folder` is in is closed.
    pub fn closes_history_of(&self, folder: &Path) -> bool {
        match Repository::holding(folder) {
            Ok(Some(repository)) => repository.git.iter().any(|git| self.closes(git)),
            Ok(None) => false,
            Err(_) => true,
        }
    }

    /// Read `path`, unless what it opens is closed.
    ///
    /// The file is opened first, and then the system says which one it is. A
    /// check of the path before would hold only until a command running beside
    /// this put a link in its place.
    ///
    /// # Errors
    ///
    /// As reading a file has them; `PermissionDenied` for a closed one.
    pub fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        use std::io::Read as _;
        // Looked at first: opening a pipe would wait for its other end.
        let found = std::fs::metadata(path)?;
        if !found.is_file() && !found.is_dir() {
            return Err(std::io::Error::new(
                ErrorKind::InvalidInput,
                format!("{} is not a regular file", path.display()),
            ));
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
        let mut file = options.open(path)?;
        let opened = koda_sandbox::descriptors::path_of(&file)?;
        if self.closes(&opened) {
            return Err(std::io::Error::new(
                ErrorKind::PermissionDenied,
                format!("{} {CLOSED}", path.display()),
            ));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

/// What `source` closes now, for a thread whose Koda folder is `koda_home`.
///
/// # Errors
///
/// It can't be told. Nothing may run then.
pub async fn now(
    source: Option<&SharedSource>,
    koda_home: Option<&Path>,
) -> Result<Option<Closed>> {
    let Some(source) = source else {
        return Ok(None);
    };
    let told = match source.rules().await {
        Ok(rules) => Closed::by(&rules, koda_home),
        Err(e) => Err(e),
    };
    told.context("Which folders are closed to this thread couldn't be told, so nothing ran")
}

/// Whether a file may be put before the model, by what is `closed`.
pub(crate) fn opens(closed: &Option<Closed>) -> impl Fn(&Path) -> bool + '_ {
    move |path| closed.as_ref().is_none_or(|closed| !closed.closes(path))
}

/// What the model reads after the path of a closed file or folder.
const CLOSED: &str = "is closed to this thread. Only the user can open it, in Koda's settings: \
     leaving the sandbox or taking another way there doesn't. Go on without it, and tell the \
     user if the task needs it.";

/// What the model reads after a command that the sandbox refused something, in
/// a thread with closed folders.
pub(crate) const COMMAND_HINT: &str = "[Some folders are closed to this thread, with the .git of \
     the repositories they are in. If that is what was refused, leaving the sandbox doesn't open \
     them: go on without, and tell the user if the task needs it.]";

/// What commands use in Koda's own folder, which stays as it is.
const USED_IN_KODA_HOME: [&str; 6] = [
    "AGENTS.md",
    "AGENTS.override.md",
    "agents",
    "config.toml",
    "skills",
    WORKTREES,
];
const WORKTREES: &str = koda_sandbox::defaults::KODA_WORKTREES_SUBDIR;

/// `rest` below `folder`; `folder` itself for an empty one, where `join` would
/// add a slash.
fn join(folder: &Path, rest: &Path) -> PathBuf {
    match rest.as_os_str().is_empty() {
        true => folder.to_path_buf(),
        false => folder.join(rest),
    }
}

/// The repository a folder is in.
struct Repository {
    /// The worktree it is in.
    top: PathBuf,
    /// The folders that hold its history: a linked worktree has two.
    git: Vec<PathBuf>,
    /// Its other worktrees.
    worktrees: Vec<PathBuf>,
}

impl Repository {
    /// The one that `folder`, resolved, is in, or is.
    ///
    /// Read from the files, as git does, and not asked of git: this runs before
    /// each call.
    fn holding(folder: &Path) -> Result<Option<Self>> {
        for top in folder.ancestors() {
            let dot_git = top.join(".git");
            let found = match dot_git.symlink_metadata() {
                Ok(found) => found,
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                    continue;
                }
                Err(e) => anyhow::bail!("couldn't look at {}: {e}", dot_git.display()),
            };
            let git = match found.is_file() {
                true => {
                    let text = std::fs::read_to_string(&dot_git)
                        .with_context(|| format!("couldn't read {}", dot_git.display()))?;
                    let leads = text.strip_prefix("gitdir:").with_context(|| {
                        format!("{} doesn't say where its repository is", dot_git.display())
                    })?;
                    resolved(&top.join(leads.trim()).clean())?
                }
                false => resolved(&dot_git)?,
            };
            let common = match std::fs::read_to_string(git.join("commondir")) {
                Ok(common) => resolved(&git.join(common.trim()).clean())?,
                Err(e) if e.kind() == ErrorKind::NotFound => git.clone(),
                Err(e) => anyhow::bail!("couldn't look at {}: {e}", git.display()),
            };
            let worktrees = worktrees_of(&common)?;
            return Ok(Some(Self {
                worktrees: worktrees.into_iter().filter(|other| other != top).collect(),
                top: top.to_path_buf(),
                git: vec![git, common],
            }));
        }
        Ok(None)
    }
}

/// The worktrees of the repository whose history is in `common`: the one it was
/// made in, and those added.
fn worktrees_of(common: &Path) -> Result<Vec<PathBuf>> {
    let main = common.file_name().is_some_and(|name| name == ".git");
    let mut worktrees: Vec<PathBuf> = common
        .parent()
        .filter(|_| main)
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    let added = match std::fs::read_dir(common.join("worktrees")) {
        Ok(added) => added,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(worktrees),
        Err(e) => anyhow::bail!("couldn't look at {}: {e}", common.display()),
    };
    for entry in added {
        let entry = entry?.path();
        // One that was removed by hand leaves an entry without the file.
        let Ok(leads) = std::fs::read_to_string(entry.join("gitdir")) else {
            continue;
        };
        if let Some(top) = entry.join(leads.trim()).clean().parent() {
            worktrees.push(resolved(top)?);
        }
    }
    Ok(worktrees)
}

/// What closes folders to a thread, shared with the sub-agents it starts: they
/// have at most what it has, and for as long.
pub type SharedSource = Arc<dyn FolderAccessSource>;
