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
//! **What the user opens for one thread** ([`Opened`]), to read: a closed file or
//! folder the model asked for by name, for the turn that runs or for as long as
//! the thread is open. It stays read-only, and any `.git` in it closed. What is
//! open for the turn is open to Koda's own file tools alone, since a command can
//! run on after it; a command let out of the sandbox, which reaches any host, gets
//! neither. Nor does a sub-agent, whose model may be another than the user was
//! told of. Codex's grants (`request_permissions`) end the same way; that only a
//! person gives one is Claude Code's, whose `ask` rules prompt in every mode.
//!
//! **What this doesn't hold:** MCP servers, which run as the user; copies of a
//! file elsewhere, a hard link among them; what a thread has read already; and
//! a background command started while a folder was still open.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context as _, Result};
use async_trait::async_trait;
pub use koda_config::FolderAccess;
use koda_sandbox::protected_folders::links_to;
use koda_sandbox::{FsPolicy, SandboxPolicy};
use path_clean::PathClean as _;
use serde::{Deserialize, Serialize};

/// Which folders are open and closed to a thread, by path: absolute, resolved
/// paths, each for all that is below it until the next one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FolderRules {
    rules: BTreeMap<PathBuf, FolderAccess>,
    /// Links that lead to a closed path, as the user named it.
    #[serde(skip)]
    links: Vec<PathBuf>,
    /// What the user opened for the thread, of what would be closed.
    #[serde(skip)]
    opened: Vec<Opening>,
}

/// A closed file or folder that the user opened to one thread, to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opening {
    path: PathBuf,
    /// The entry of the list that closed it. Another one closes it anew.
    rule: PathBuf,
    /// The histories of the repositories in it, which stay closed.
    histories: Vec<PathBuf>,
    /// Only until the turn ends.
    once: bool,
}

/// What the user opened to one thread beyond its list. In memory only: it is gone
/// when the thread closes.
#[derive(Debug, Default)]
pub struct Opened(Mutex<Vec<Opening>>);

impl Opened {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Opening>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Open these until the turn ends or, where they aren't for it alone, the
    /// thread closes. Each call checks again that they may be
    /// ([`FolderRules::opening`]).
    pub fn open(&self, openings: Vec<Opening>) {
        let mut opened = self.lock();
        for opening in openings {
            opened.retain(|was| was.path != opening.path || !was.once);
            opened.push(opening);
        }
    }

    /// The turn is over, and with it what was open for it alone.
    pub fn end_turn(&self) {
        self.lock().retain(|opening| !opening.once);
    }
}

impl Opening {
    /// What opens what was `asked` for ([`Closed::ask_for`]): for the turn alone,
    /// with `once`. Looks through a folder for repositories, which can take long.
    pub fn of(asked: &AskedFor, once: bool) -> Self {
        let mut histories = Vec::new();
        histories_in(&asked.path, &mut histories);
        Self {
            path: asked.path.clone(),
            rule: asked.rule.clone(),
            histories,
            once,
        }
    }
}

/// The `.git` of each repository in `folder`, no link followed.
fn histories_in(folder: &Path, found: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    for entry in entries {
        if entry.file_name() == ".git" {
            found.push(entry.path());
        } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            histories_in(&entry.path(), found);
        }
    }
}

/// `source` for a sub-agent: without what the user opened to its thread.
pub fn for_sub_agent(source: SharedSource) -> SharedSource {
    Arc::new(ForSubAgent(source, Opened::default()))
}

struct ForSubAgent(SharedSource, Opened);

#[async_trait]
impl FolderAccessSource for ForSubAgent {
    async fn rules(&self) -> Result<FolderRules> {
        Ok(self.0.rules().await?.opening(&self.1))
    }
    fn opened(&self) -> &Opened {
        &self.1
    }
}

/// Says which folders are closed to a thread, as it is now: asked anew for each
/// call, so that a change holds from the next one on. An error closes
/// everything: the call isn't run.
#[async_trait]
pub trait FolderAccessSource: Send + Sync {
    /// The thread's rules, with what is [`opened`](Self::opened)
    /// ([`FolderRules::opening`]).
    async fn rules(&self) -> Result<FolderRules>;
    /// What the user opened to the thread beyond its list.
    fn opened(&self) -> &Opened;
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
        let named = |list: &BTreeMap<String, FolderAccess>| {
            let list = list.iter();
            list.map(|(path, access)| Ok((as_named(path)?, *access)))
                .collect::<Result<Vec<(PathBuf, FolderAccess)>>>()
        };
        let (everywhere, project) = (named(everywhere)?, named(project)?);
        let mut links: Vec<PathBuf> = everywhere
            .iter()
            .chain(&project)
            .filter(|(_, access)| *access != FolderAccess::Open)
            .flat_map(|(path, _)| links_to(path))
            .collect();
        links.sort();
        links.dedup();
        let mut rules = by_place(&everywhere, &links)?;
        for (path, access) in by_place(&project, &links)? {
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
        Ok(Self {
            rules,
            links,
            opened: Vec::new(),
        })
    }

    /// These rules with what the user `opened`, as far as it may be. What the list
    /// has closed anew since is opened no more, whatever becomes of the list.
    pub fn opening(mut self, opened: &Opened) -> Self {
        let mut opened = opened.lock();
        opened.retain(|o| self.nearest(&o.path) == Some((&o.rule, FolderAccess::Ask)));
        self.opened = opened.clone();
        drop(opened);
        self
    }

    /// The same with what was opened as rules of their own: what the thread could
    /// read, for the record of it.
    pub fn as_read(&self) -> Self {
        let mut rules = self.rules.clone();
        let opened = self.opened.iter();
        rules.extend(opened.map(|o| (o.path.clone(), FolderAccess::Open)));
        Self {
            rules,
            ..Default::default()
        }
    }

    /// The rule nearest above `path`, resolved, or on it.
    fn nearest(&self, path: &Path) -> Option<(&PathBuf, FolderAccess)> {
        let mut above = path.ancestors();
        let nearest = above.find_map(|folder| self.rules.get_key_value(folder));
        nearest.map(|(at, access)| (at, *access))
    }

    /// Whether `path`, resolved, is closed.
    fn closes(&self, path: &Path) -> bool {
        let nearest = self.nearest(path);
        nearest.is_some_and(|(_, access)| access != FolderAccess::Open)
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
            ..Default::default()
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

/// One list's rules by where its paths lead. Of two names for one folder the
/// stricter counts.
///
/// An open path counts only if it is reached without a link, or through those
/// that lead to a closed one too (`links`), as where all of it is behind one.
/// Any other link may be a command's, put in the place of the open folder to
/// open what it leads to.
fn by_place(
    list: &[(PathBuf, FolderAccess)],
    links: &[PathBuf],
) -> Result<BTreeMap<PathBuf, FolderAccess>> {
    let mut rules = BTreeMap::new();
    for (named, access) in list {
        if *access == FolderAccess::Open && links_to(named).iter().any(|l| !links.contains(l)) {
            tracing::warn!(
                "folder_access: {} is reached through a link, so it isn't opened",
                named.display()
            );
            continue;
        }
        let at = rules.entry(resolved(named)?).or_insert(*access);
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
    /// In the sandbox's words. Held in place is what decides what is closed:
    /// links that lead to a closed folder, a worktree's `.git` file, which leads
    /// to its repository, and Koda's settings. Without what the user opened.
    listed: FsPolicy,
    /// The same with it, as the file tools have it.
    fs: FsPolicy,
    /// Koda's settings and what else decides what a thread may do, which stay as
    /// they are: the list itself is among them.
    settings: Vec<PathBuf>,
    /// What closed them, for the question about opening one.
    rules: FolderRules,
    /// What the user opened, by every name it has here.
    opened: Vec<Opening>,
    #[cfg(unix)]
    places: Vec<(Place, PathBuf)>,
}

/// What gets a policy with the closed folders in it ([`Closed::close_in`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reader {
    /// One of Koda's own file tools.
    Tool,
    /// A command in the sandbox, which can run on after the turn.
    Command,
    /// A command let out of the sandbox, which can reach any host.
    Outside,
}

/// What a thread asks the user to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskedFor {
    /// Where it is, links resolved.
    pub path: PathBuf,
    /// The entry of the list that closes it.
    pub rule: PathBuf,
    /// `None` when nothing is there.
    pub is_folder: Option<bool>,
}

impl Closed {
    /// What `rules` close, with what goes with it, for a thread that works in
    /// `project` and whose Koda folder is `koda_home`. `None` when nothing is
    /// closed.
    ///
    /// # Errors
    ///
    /// Something about a closed folder can't be told, such as where its
    /// repository is: then nothing can be let through.
    pub fn by(
        rules: &FolderRules,
        project: &Path,
        koda_home: Option<&Path>,
    ) -> Result<Option<Self>> {
        if !rules.closes_any() {
            return Ok(None);
        }
        let mut closed: Vec<PathBuf> = rules.closed().cloned().collect();
        let mut open: Vec<PathBuf> = rules.open().cloned().collect();
        let mut held = rules.links.clone();
        for folder in rules.closed() {
            // All of them: an outer repository may have the folder's files in
            // its history though it has one of its own now.
            for repository in Repository::all_holding(folder)? {
                let inside = |path: &PathBuf| {
                    let below = path.strip_prefix(&repository.top).ok();
                    let below = below.filter(|_| path.starts_with(folder));
                    below.map(Path::to_path_buf)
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
                closed.extend(repository.git);
                for top in repository.worktrees.iter().chain([&repository.top]) {
                    let git = top.join(".git");
                    // A file or a link that leads to the history.
                    if git.symlink_metadata().is_ok_and(|found| !found.is_dir()) {
                        held.extend(links_to(&git));
                        held.push(git);
                    }
                }
            }
        }
        // The checkout the thread works in, if it is one. Of a repository that is
        // in a closed folder it is a copy of that.
        let own = Repository::all_holding(&resolved(project)?)?
            .into_iter()
            .next();
        if let Some(own) = &own {
            let copies = own.worktrees.iter().any(|other| rules.closes(other));
            if copies && !rules.rules.contains_key(&own.top) {
                closed.push(own.top.clone());
            }
        }
        let mut settings = Vec::new();
        if let Some(home) = koda_home {
            let home = resolved(home)?;
            for name in USED_IN_KODA_HOME {
                let place = home.join(name);
                // By where it leads, too: `config.toml` may be a link.
                let real = resolved(&place)?;
                held.extend(links_to(&place));
                settings.extend([place, real]);
            }
            settings.dedup();
            held.extend(settings.iter().cloned());
            open.extend(USED_IN_KODA_HOME.map(|name| home.join(name)));
            // Of its worktrees only the thread's own: another can be a copy of a
            // closed folder, also one made while a command of this runs. That
            // the others of its repository are there may be seen, or git takes
            // them for deleted ones and forgets them.
            let worktrees = home.join(koda_sandbox::defaults::KODA_WORKTREES_SUBDIR);
            if let Some(own) = own {
                let others = own.worktrees.iter().map(|top| top.join(".git"));
                let others = others.filter(|git| git.starts_with(&worktrees) && git.is_file());
                open.extend(others);
                let own = own.top;
                if own.starts_with(&worktrees) && !closed.contains(&own) {
                    open.push(own);
                }
            }
            closed.push(home);
        }
        // Git goes on working in a folder that the list itself opens.
        let histories = rules.opened.iter().flat_map(|opening| &opening.histories);
        closed.extend(histories.filter(|git| rules.closes(git)).cloned());
        // On Linux a folder can be mounted under a second name, with what is open in it.
        let names = |path: &Path| {
            let names = koda_sandbox::outside::names_now(path);
            names.context("couldn't read which file systems are mounted")
        };
        for list in [&mut closed, &mut open] {
            for path in list.clone() {
                list.extend(names(&path)?);
            }
        }
        // By its name alone: a copy in another worktree wasn't asked for. Read-only.
        let mut opened = rules.opened.clone();
        for opening in &rules.opened {
            let named = |path| Opening {
                path,
                ..opening.clone()
            };
            opened.extend(names(&opening.path)?.into_iter().map(named));
        }
        held.extend(opened.iter().map(|opening| opening.path.clone()));
        for list in [&mut closed, &mut open, &mut held] {
            list.sort();
            list.dedup();
        }
        let mut closed = Self {
            #[cfg(unix)]
            places: closed
                .iter()
                .filter_map(|path| Some((place(path)?, path.clone())))
                .collect(),
            listed: FsPolicy {
                deny_read: closed.into_iter().map(Into::into).collect(),
                allow_read_within_deny: open.into_iter().map(Into::into).collect(),
                held: held.into_iter().map(Into::into).collect(),
                ..Default::default()
            },
            fs: FsPolicy::default(),
            settings,
            rules: rules.clone(),
            opened,
        };
        closed.fs = closed.for_reader(Reader::Tool);
        Ok(Some(closed))
    }

    /// What is closed to `reader`.
    fn for_reader(&self, reader: Reader) -> FsPolicy {
        let opened = self.opened.iter().filter(|opening| match reader {
            Reader::Tool => true,
            Reader::Command => !opening.once,
            Reader::Outside => false,
        });
        let opened: Vec<&Path> = opened.map(|opening| opening.path.as_path()).collect();
        let mut fs = self.listed.clone();
        // Of a path that is closed and open, closed counts.
        fs.deny_read
            .retain(|path| !opened.contains(&path.as_path()));
        let opened = opened.into_iter().map(Path::to_path_buf);
        fs.allow_read_within_deny.extend(opened.map(Into::into));
        fs
    }

    /// `policy` with these folders closed, for `reader`.
    pub fn close_in(&self, policy: &SandboxPolicy, reader: Reader) -> SandboxPolicy {
        let closed = self.for_reader(reader);
        let mut policy = policy.clone();
        let fs = &mut policy.fs;
        fs.deny_read.extend(closed.deny_read);
        fs.allow_read_within_deny
            .extend(closed.allow_read_within_deny);
        fs.held.extend(closed.held);
        policy
    }

    /// Whether the thread can ask for something closed.
    pub fn can_be_asked(&self) -> bool {
        let mut rules = self.rules.rules.values();
        rules.any(|access| *access == FolderAccess::Ask)
    }

    /// What the thread asks for by `path`, relative to `project_root` or absolute,
    /// or why the user can't be asked for it.
    ///
    /// That nothing is there isn't a reason: the model would learn it without a
    /// question.
    ///
    /// # Errors
    ///
    /// It isn't closed, or it isn't the list alone that closes it.
    pub fn ask_for(&self, project_root: &Path, path: &str) -> Result<AskedFor, String> {
        let named = crate::tools::resolve_path_unrestricted(project_root, path);
        let shown = named.display();
        let real = resolved(&named).map_err(|e| format!("{e:#}"))?;
        if !self.closes(&named) {
            return Err(format!("{shown} isn't closed to this thread: read it."));
        }
        // Of what the list closes, a repository's history goes on being closed.
        let is_git = |part: std::path::Component<'_>| part.as_os_str() == ".git";
        let deepest = |list: &[koda_sandbox::PathPattern]| {
            let above = list.iter().map(koda_sandbox::PathPattern::as_path);
            let above = above.filter(|closed| real.starts_with(closed));
            above.map(|closed| closed.components().count()).max()
        };
        let by_the_list = self.rules.nearest(&real).filter(|(at, access)| {
            let depth = Some(at.components().count());
            *access == FolderAccess::Ask
                && depth == deepest(&self.listed.deny_read)
                && !real.components().any(is_git)
        });
        let Some((rule, _)) = by_the_list else {
            return Err(format!(
                "{shown} is closed for good: the user isn't asked for it. Go on without it."
            ));
        };
        let found = std::fs::metadata(&real).ok();
        Ok(AskedFor {
            is_folder: found.map(|found| found.is_dir()),
            rule: rule.clone(),
            path: real,
        })
    }

    /// Whether `path`, as given or by where it leads, is closed. One that can't
    /// be looked at counts as closed.
    pub fn closes(&self, path: &Path) -> bool {
        let Ok(real) = resolved(path) else {
            return true;
        };
        self.fs.closes(path)
            || self.fs.closes(&real)
            || self.is_a_closed_place(&real)
            || self.is_newer_history(&real)
    }

    /// Whether `real` is in a `.git` that came into an opened folder since.
    fn is_newer_history(&self, real: &Path) -> bool {
        let below = |opening: &Opening| {
            let below = real.strip_prefix(&opening.path);
            below.is_ok_and(|below| below.iter().any(|part| part == ".git"))
                && self.rules.closes(real)
        };
        self.opened.iter().any(below)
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
        let opened = |path: &Path| self.opened.iter().any(|o| path.starts_with(&o.path));
        if opened(&path) || resolved(&path).map_or(true, |real| opened(&real)) {
            return Some(format!(
                "{} is in a private folder that the user opened to this thread only to read.",
                path.display()
            ));
        }
        self.holds(&path).then(|| {
            format!(
                "{} is one of Koda's settings, which only the user changes while folders are \
                 closed to this thread. Tell them what to change.",
                path.display()
            )
        })
    }

    /// Whether `path`, as given or by where it leads, is one of Koda's settings.
    /// One that can't be looked at counts as one.
    pub fn holds(&self, path: &Path) -> bool {
        let held = |path: &Path| {
            self.settings
                .iter()
                .any(|setting| path.starts_with(setting))
        };
        held(path) || resolved(path).map_or(true, |real| held(&real))
    }

    /// Whether the history of the repository `folder` is in is closed.
    pub fn closes_history_of(&self, folder: &Path) -> bool {
        let Ok(repositories) = Repository::all_holding(folder) else {
            return true;
        };
        let mut git = repositories.iter().flat_map(|repository| &repository.git);
        git.any(|git| self.closes(git))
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

/// What `source` closes now, for a thread that works in `project` and whose Koda
/// folder is `koda_home`.
///
/// # Errors
///
/// It can't be told. Nothing may run then.
pub async fn now(
    source: Option<&SharedSource>,
    project: &Path,
    koda_home: Option<&Path>,
) -> Result<Option<Closed>> {
    let Some(source) = source else {
        return Ok(None);
    };
    let told = match source.rules().await {
        Ok(rules) => Closed::by(&rules, project, koda_home),
        Err(e) => Err(e),
    };
    told.context("Which folders are closed to this thread couldn't be told, so nothing ran")
}

/// Whether a file may be put before the model, by what is `closed`.
pub(crate) fn opens(closed: &Option<Closed>) -> impl Fn(&Path) -> bool + '_ {
    move |path| closed.as_ref().is_none_or(|closed| !closed.closes(path))
}

/// What the model reads after the path of a closed file or folder.
const CLOSED: &str = "is closed to this thread. Only the user can open it: if the task needs it \
     and you have the tool `RequestFolderAccess`, ask them with that. Leaving the sandbox or \
     taking another way there doesn't open it. Otherwise go on without it, and tell the user.";

/// What the model reads after a command that the sandbox refused something, in
/// a thread with closed folders.
pub(crate) const COMMAND_HINT: &str = "[Some folders are closed to this thread, with the .git of \
     the repositories they are in. If that is what was refused, leaving the sandbox doesn't open \
     them. If the task needs one and you have the tool `RequestFolderAccess`, ask the user with \
     that; otherwise go on without, and tell them.]";

/// What commands use in Koda's own folder, which stays as it is.
const USED_IN_KODA_HOME: [&str; 5] = [
    "AGENTS.md",
    "AGENTS.override.md",
    "agents",
    "config.toml",
    "skills",
];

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
    /// Those that `folder`, resolved, is in, the nearest first, itself included.
    ///
    /// Read from the files, as git does, and not asked of git: this runs before
    /// each call.
    fn all_holding(folder: &Path) -> Result<Vec<Self>> {
        let mut found = Vec::new();
        for top in folder.ancestors() {
            found.extend(Self::at(top)?);
        }
        Ok(found)
    }

    /// The one whose worktree is `top`.
    fn at(top: &Path) -> Result<Option<Self>> {
        let dot_git = top.join(".git");
        let found = match dot_git.symlink_metadata() {
            Ok(found) => found,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Ok(None);
            }
            Err(e) => anyhow::bail!("couldn't look at {}: {e}", dot_git.display()),
        };
        let git = match found.is_file() {
            true => {
                let text = std::fs::read_to_string(&dot_git)
                    .with_context(|| format!("couldn't read {}", dot_git.display()))?;
                // Git doesn't take any other for a repository either.
                let Some(leads) = text.strip_prefix("gitdir:") else {
                    return Ok(None);
                };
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
        Ok(Some(Self {
            worktrees: worktrees.into_iter().filter(|other| other != top).collect(),
            top: top.to_path_buf(),
            git: vec![git, common],
        }))
    }
}

/// Where the settings of the repository in `common` say it is checked out, as a
/// submodule's do.
fn worktree_in_settings(common: &Path) -> Result<Option<PathBuf>> {
    let settings = std::fs::read_to_string(common.join("config")).unwrap_or_default();
    let named = settings.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("worktree")
            .then(|| value.trim())
    });
    named
        .map(|path| resolved(&common.join(path.trim_matches('"')).clean()))
        .transpose()
}

/// The worktrees of the repository whose history is in `common`: the one it was
/// made in, and those added.
fn worktrees_of(common: &Path) -> Result<Vec<PathBuf>> {
    let main = match common.file_name().is_some_and(|name| name == ".git") {
        true => common.parent().map(Path::to_path_buf),
        false => worktree_in_settings(common)?,
    };
    let mut worktrees: Vec<PathBuf> = main.into_iter().collect();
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
