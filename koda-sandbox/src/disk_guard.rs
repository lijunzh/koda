//! Stopping a command that is filling the disk.
//!
//! The output Koda reads from a command is bounded, but not what the command
//! writes to files. One mistake in a redirect is enough: `grep x *.txt >
//! all.txt` reads what it writes, and never ends. A full disk then breaks
//! every other program on the machine.
//!
//! ## When a command is stopped
//!
//! While a command runs, Koda looks at the free space of the folders it can
//! write. Space runs low at [`LIMIT`], or at half of the most that was free
//! while the command ran, if that is less: a command can still run on a disk
//! that is nearly full, such as the one that makes room.
//!
//! Then the command that took the space is stopped, which needn't be one of
//! Koda's: a download elsewhere doesn't stop a dev server. Koda starts to count
//! at twice the limit, and compares, look by look, what went with what a command
//! wrote.
//!
//! - **It took at least half of what went,** and a tenth of the limit, and most
//!   of what it wrote is still taken. That tells it from a command that writes the
//!   same file over and over, or deletes what it wrote, unless that happens to
//!   write just as much as goes. Of several, it is the one that kept most of what
//!   it wrote.
//! - **Or no command that still runs took that much,** and half of the limit is
//!   gone as well. It is then the command that keeps the kernel busiest while
//!   space goes.
//!   macOS forgets what a process wrote when it ends, so a loop that runs `cat`
//!   over and over is found only this way. So is a command that fills a file
//!   system in memory on Linux.
//!
//! Stopping a command doesn't bring the space back, so the others that can write
//! to that disk are measured from what is free then.

use crate::process_tree::{ProcessTree, Usage};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

/// The free space, in bytes, below which a command that fills the disk is
/// stopped. A fast disk takes about 2 GB a second, so this leaves a few
/// seconds to notice.
pub const LIMIT: u64 = 10_000_000_000;

/// How often Koda looks while there is plenty of space, and with less than
/// [`PLENTY`] on any of the disks.
const CALM: Duration = Duration::from_secs(1);
const CLOSE: Duration = Duration::from_millis(250);
const PLENTY: u64 = 4 * LIMIT;

/// How busy a command has to keep the kernel to be taken for the one that fills
/// the disk: this part of the time, over at least [`BUSY_FOR`].
const BUSY: f64 = 0.1;
const BUSY_FOR: Duration = Duration::from_secs(1);

/// The part of what a command wrote that must still be taken for it to be the one
/// that fills the disk.
const STAYS: f64 = 0.75;

/// What a command writes can take the disk's space a little later. What has no
/// match yet is kept for the next looks, less of it each time.
const KEPT: f64 = 0.9;

/// Why a command was stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskFilled {
    /// The bytes that were left.
    pub free: u64,
    /// The bytes of it that the command had taken since space ran low, where that
    /// is known. Otherwise it is only the likeliest to have filled the disk.
    pub written: Option<u64>,
}

impl std::fmt::Display for DiskFilled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Koda stopped this command because it was filling the disk: {} is left",
            size(self.free)
        )?;
        match self.written {
            Some(written) => write!(f, ", and it had just written {}. ", size(written))?,
            None => write!(
                f,
                ". Koda can't tell how much it wrote, but it was the busiest command as the \
                 space went. "
            )?,
        }
        f.write_str(
            "What it wrote is still there: find the file that grew, and delete it if it isn't \
             needed. Don't run the command again unchanged. One that reads the file it writes to \
             never ends.",
        )
    }
}

impl DiskFilled {
    /// The same in a line, for the user: `what` is the command.
    pub fn in_short(&self, what: &str) -> String {
        let left = size(self.free);
        format!("Koda stopped a command because it was filling the disk ({left} is left): {what}")
    }
}

/// `9.6 GB`, `120 MB`.
fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1_000_000_000 => format!("{:.1} GB", b as f64 / 1e9),
        b => format!("{} MB", b / 1_000_000),
    }
}

/// The disk that a folder is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disk {
    /// Its device number.
    pub id: u64,
    /// Its size in bytes.
    pub size: u64,
    /// The bytes that are free.
    pub free: u64,
    /// It is in memory on Linux, which doesn't count what a command writes there.
    pub in_memory: bool,
}

impl Disk {
    /// Whether the two share their space. APFS volumes and Btrfs subvolumes do,
    /// with a number each, and have the same size.
    fn is(&self, other: &Self) -> bool {
        self.id == other.id || self.size == other.size
    }
}

/// Tells what disk a folder is on; `None` where that can't be told.
type FindDisk = dyn Fn(&Path) -> Option<Disk> + Send + Sync;

/// Watches the commands it is given ([`Self::watch`]).
#[derive(Clone)]
pub struct DiskGuard(Arc<Inner>);

struct Inner {
    disk: Box<FindDisk>,
    /// What runs, by the folders it can write. Each folder has a thread of its
    /// own, as long as a command is listed: a drive that doesn't answer holds
    /// up only its own.
    folders: Mutex<HashMap<PathBuf, Folder>>,
    /// A command was added.
    added: Condvar,
}

struct Folder {
    /// The disk it is on, when last looked at.
    disk: Option<Disk>,
    /// How much less is free than in the first look.
    went: i64,
    entries: Vec<Entry>,
}

/// A command as one folder's thread sees it.
struct Entry {
    command: Weak<Watched>,
    /// The most that was free while it ran.
    most: u64,
    /// What it has done since there was space enough.
    count: Option<Count>,
}

/// What a folder's thread sees of one command in one look.
#[derive(Clone, Copy)]
struct Look {
    usage: Usage,
    /// The bytes that are free, and that went or came back since the last look.
    free: u64,
    went: u64,
    came: u64,
    /// What went from other disks the command can write.
    elsewhere: i64,
}

struct Count {
    /// At the start of the count.
    start: Look,
    /// The bytes written until the last look.
    written: u64,
    /// What it wrote, and what went in the last look, without a match so far.
    unmatched: (f64, f64),
    /// What it wrote as as much went, less what came back.
    took: f64,
    /// The look at which its time in the kernel was last noted, and when it was.
    noted: (Instant, Look),
    /// The part of the time since the note before that it kept the kernel busy.
    busy: f64,
    /// What was free when it became busy, if it is.
    busy_from: Option<u64>,
}

impl Count {
    fn start(look: Look) -> Self {
        Self {
            start: look,
            written: look.usage.written,
            unmatched: (0.0, 0.0),
            took: 0.0,
            noted: (Instant::now(), look),
            busy: 0.0,
            busy_from: None,
        }
    }

    fn add(&mut self, look: Look) {
        let (mut wrote, mut went) = self.unmatched;
        wrote += look.usage.written.saturating_sub(self.written) as f64;
        let now = look.went as f64;
        went += now;
        self.written = look.usage.written;
        let took = wrote.min(went);
        self.took = (self.took + took - look.came as f64).max(0.0);
        // What went is kept for one look, in which the writing shows at the latest.
        self.unmatched = ((wrote - took) * KEPT, (went - took).min(now));

        let (at, before) = self.noted;
        let passed = at.elapsed();
        if passed >= BUSY_FOR {
            let kernel = look.usage.kernel.saturating_sub(before.usage.kernel);
            self.busy = kernel.div_duration_f64(passed);
            self.busy_from = (self.busy >= BUSY).then(|| self.busy_from.unwrap_or(before.free));
            self.noted = (Instant::now(), look);
        }
    }

    /// The bytes it took from this disk, when that is most of what went, and of
    /// what it wrote, with the part of it that this is.
    fn took(&self, look: Look, limit: u64) -> Option<(u64, f64)> {
        let went = self.start.free.saturating_sub(look.free);
        let (took, wrote) = (self.took as u64, self.wrote(look));
        // What it wrote to another disk was no part of what went here. When it
        // wrote enough for both, `took` is right as it is.
        let (took, wrote) = match self.elsewhere(look) {
            there if self.fills_both(look) => (took, wrote.saturating_sub(there)),
            there => (took.saturating_sub(there), wrote),
        };
        let stayed = took as f64 / wrote.max(1) as f64;
        (took >= (went / 2).max(limit / 10) && stayed >= STAYS).then_some((took, stayed))
    }

    /// Whether it wrote as much as went here and from other disks together.
    fn fills_both(&self, look: Look) -> bool {
        let went = self.start.free.saturating_sub(look.free);
        let all = went.saturating_add(self.elsewhere(look));
        self.wrote(look) as f64 >= STAYS * all as f64
    }

    /// How busy it is, when space goes as it is.
    fn busy(&self, look: Look, limit: u64) -> Option<f64> {
        let went = self.busy_from?.saturating_sub(look.free);
        // Unless it is busy writing to another disk, as far as that can be told
        // when something else takes space there too. At the last, it goes.
        let elsewhere = self.elsewhere(look);
        let writes_there = look.free >= limit / 4
            && elsewhere >= limit / 10
            && self.wrote(look) >= elsewhere / 2
            && !self.fills_both(look);
        (went >= limit / 10 && !writes_there).then_some(self.busy)
    }

    /// The bytes it has written, to whatever disk.
    fn wrote(&self, look: Look) -> u64 {
        let before = self.start.usage.written;
        look.usage.written.saturating_sub(before)
    }

    /// What went from other disks meanwhile.
    fn elsewhere(&self, look: Look) -> u64 {
        let went = look.elsewhere.saturating_sub(self.start.elsewhere);
        u64::try_from(went).unwrap_or(0)
    }
}

struct Watched {
    leader: u32,
    /// Looked at from the start, to know a program that leaves the command's
    /// session before what started it is gone.
    tree: Mutex<ProcessTree>,
    filled: Mutex<Option<DiskFilled>>,
    /// It has ended, and its process id may be another's. Held during the kill.
    over: Mutex<bool>,
}

/// A command that is being watched, until this is dropped.
pub struct DiskWatch(Arc<Watched>);

impl DiskWatch {
    /// Why the guard stopped the command, if it did.
    pub fn filled(&self) -> Option<DiskFilled> {
        lock(&self.0.filled).clone()
    }
}

impl Drop for DiskWatch {
    fn drop(&mut self) {
        *lock(&self.0.over) = true;
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Default for DiskGuard {
    /// The one that all commands of this process share, so that it can tell
    /// which of them fills the disk.
    fn default() -> Self {
        static SHARED: LazyLock<DiskGuard> = LazyLock::new(|| DiskGuard::new(disk_of));
        SHARED.clone()
    }
}

impl DiskGuard {
    /// A guard that asks `disk` how much is free in a folder.
    pub fn new(disk: impl Fn(&Path) -> Option<Disk> + Send + Sync + 'static) -> Self {
        Self(Arc::new(Inner {
            disk: Box::new(disk),
            folders: Mutex::default(),
            added: Condvar::new(),
        }))
    }

    /// Watch the command whose session `leader` leads
    /// ([`crate::process_group::isolate`]), which can write in `folders`.
    pub fn watch(&self, leader: u32, folders: impl IntoIterator<Item = PathBuf>) -> DiskWatch {
        let command = Arc::new(Watched {
            leader,
            tree: Mutex::new(ProcessTree::new(leader)),
            filled: Mutex::default(),
            over: Mutex::new(false),
        });
        let mut watched = lock(&self.0.folders);
        for folder in folders {
            let entry = Entry {
                command: Arc::downgrade(&command),
                most: 0,
                count: None,
            };
            if let Some(known) = watched.get_mut(&folder) {
                known.entries.push(entry);
                continue;
            }
            let (guard, of) = (self.0.clone(), folder.clone());
            let thread = std::thread::Builder::new().name("disk-guard".into());
            match thread.spawn(move || guard.look_after(&of)) {
                Ok(_) => {
                    let entries = vec![entry];
                    watched.insert(
                        folder,
                        Folder {
                            disk: None,
                            went: 0,
                            entries,
                        },
                    );
                }
                Err(e) => tracing::warn!("free disk space isn't watched: {e}"),
            }
        }
        drop(watched);
        self.0.added.notify_all();
        DiskWatch(command)
    }
}

impl Inner {
    /// Look at the free space of `folder` until no command is left in it.
    fn look_after(&self, folder: &Path) {
        loop {
            // It can take long, so nothing is locked.
            let disk = (self.disk)(folder);
            let mut folders = lock(&self.folders);
            let Some(here) = folders.get_mut(folder) else {
                return;
            };
            here.entries
                .retain(|entry| entry.command.upgrade().is_some_and(|c| c.runs()));
            if here.entries.is_empty() {
                folders.remove(folder);
                return;
            }
            let Some(disk) = disk else {
                let _ = self.added.wait_timeout(folders, CALM);
                continue;
            };
            let before = here.disk.replace(disk).filter(|d| d.is(&disk));
            let before = before.map_or(disk.free, |before| before.free);
            here.went += before.cast_signed() - disk.free.cast_signed();
            // Out of the map, to look at the others.
            let mut entries = std::mem::take(&mut here.entries);
            let stop = filling(&mut entries, disk.free, before, |command| {
                elsewhere(&folders, disk, command)
            });
            if let Some(here) = folders.get_mut(folder) {
                here.entries = entries;
            }
            if let Some((command, filled)) = stop {
                // The space stays taken: the others are measured from here, in
                // all folders on this disk.
                let on_it = folders
                    .values_mut()
                    .filter(|other| other.disk.is_some_and(|d| d.is(&disk)));
                for entry in on_it.flat_map(|other| &mut other.entries) {
                    entry.most = 0;
                    entry.count = None;
                }
                drop(folders);
                command.stop(filled);
                continue;
            }
            // All at the same pace, to compare what went from one disk and another.
            let close = |f: &Folder| f.disk.is_some_and(|disk| disk.free < PLENTY);
            let pause = if folders.values().any(close) {
                CLOSE
            } else {
                CALM
            };
            let _ = self.added.wait_timeout(folders, pause);
        }
    }
}

/// What went from the disks other than `disk` that `command` can write.
fn elsewhere(folders: &HashMap<PathBuf, Folder>, disk: Disk, command: &Weak<Watched>) -> i64 {
    let mut others: Vec<(Disk, i64)> = Vec::new();
    for folder in folders.values() {
        let Some(other) = folder
            .disk
            .filter(|other| !other.is(&disk) && !other.in_memory)
        else {
            continue;
        };
        if folder.entries.iter().any(|e| e.command.ptr_eq(command)) {
            match others.iter_mut().find(|(known, _)| known.is(&other)) {
                Some((_, went)) => *went = folder.went.max(*went),
                None => others.push((other, folder.went)),
            }
        }
    }
    others.iter().map(|(_, went)| went).sum()
}

/// The command that is to be stopped with `free` bytes left, if one is, and why.
/// In the last look `before` were free.
fn filling(
    entries: &mut [Entry],
    free: u64,
    before: u64,
    elsewhere: impl Fn(&Weak<Watched>) -> i64,
) -> Option<(Arc<Watched>, DiskFilled)> {
    // The one that took the space, and the busiest one.
    let mut taker: Option<(Arc<Watched>, u64, f64)> = None;
    let mut busiest: Option<(Arc<Watched>, f64)> = None;
    // One took most of what went, be it within its own limit.
    let mut explained = false;
    for entry in entries {
        let Some(command) = entry.command.upgrade() else {
            continue;
        };
        entry.most = entry.most.max(free);
        let limit = LIMIT.min(entry.most / 2);
        // Counting starts early, so that there is something to go by.
        let calm = free >= 2 * limit;
        // The threads of the folders share what one of them saw.
        let fresh = if calm { CALM } else { CLOSE } / 2;
        // Locked only while it is being stopped.
        let Ok(mut tree) = command.tree.try_lock() else {
            continue;
        };
        let usage = tree.usage(fresh);
        drop(tree);
        let look = Look {
            usage,
            free,
            went: before.saturating_sub(free),
            came: free.saturating_sub(before),
            elsewhere: elsewhere(&entry.command),
        };
        let count = match &mut entry.count {
            Some(count) if !calm => count,
            count => count.insert(Count::start(look)),
        };
        if calm {
            continue;
        }
        count.add(look);
        // It may have ended without anyone having asked yet.
        if !usage.alive {
            continue;
        }
        let took = count.took(look, limit);
        explained |= took.is_some();
        if free < limit
            && let Some((took, stayed)) = took
            && taker.as_ref().is_none_or(|(_, _, most)| *most < stayed)
        {
            taker = Some((command.clone(), took, stayed));
        }
        if free < limit / 2
            && let Some(busy) = count.busy(look, limit)
            && busiest.as_ref().is_none_or(|(_, most)| *most < busy)
        {
            busiest = Some((command, busy));
        }
    }
    let (command, written) = match (taker, busiest) {
        (Some((command, took, _)), _) => (command, Some(took)),
        (None, Some((command, _))) if !explained => (command, None),
        _ => return None,
    };
    Some((command, DiskFilled { free, written }))
}

impl Watched {
    /// Whether it still runs, and isn't being stopped.
    fn runs(&self) -> bool {
        self.over.try_lock().is_ok_and(|over| !*over)
    }

    /// Kill it with all it started, and keep the reason.
    fn stop(&self, filled: DiskFilled) {
        let mut over = lock(&self.over);
        let mut tree = lock(&self.tree);
        // One that has just ended wasn't stopped, and its files may be complete.
        if *over || !tree.usage(Duration::ZERO).alive {
            return;
        }
        tracing::warn!("stopping command {}: {filled:?}", self.leader);
        // First, so that whoever sees it end finds out why.
        *lock(&self.filled) = Some(filled);
        tree.kill();
        *over = true;
    }
}

/// The disk `folder` is on, and the bytes the user can still write there. Not
/// by `statvfs`, which counts blocks in 32 bits on macOS: a drive of over 16 TB
/// could look full.
#[cfg(target_os = "macos")]
fn disk_of(folder: &Path) -> Option<Disk> {
    use std::os::unix::{ffi::OsStrExt as _, fs::MetadataExt as _};
    let id = std::fs::metadata(folder).ok()?.dev();
    let folder = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    // SAFETY: a struct of integers, for which zeros are a value.
    let mut disk: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: a string that ends, and a struct to fill in, for the time of the call.
    let told = unsafe { libc::statfs(folder.as_ptr(), &raw mut disk) } == 0;
    let bytes = |blocks: u64| blocks.saturating_mul(u64::from(disk.f_bsize));
    told.then(|| Disk {
        id,
        size: bytes(disk.f_blocks),
        free: bytes(disk.f_bavail),
        in_memory: false,
    })
}

/// The disk `folder` is on, and the bytes the user can still write there.
#[cfg(target_os = "linux")]
fn disk_of(folder: &Path) -> Option<Disk> {
    use std::os::unix::{ffi::OsStrExt as _, fs::MetadataExt as _};
    let id = std::fs::metadata(folder).ok()?.dev();
    let folder = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    // SAFETY: a struct of integers, for which zeros are a value.
    let mut disk: libc::statfs64 = unsafe { std::mem::zeroed() };
    // SAFETY: a string that ends, and a struct to fill in, for the time of the call.
    let told = unsafe { libc::statfs64(folder.as_ptr(), &raw mut disk) } == 0;
    #[allow(
        clippy::unnecessary_cast,
        reason = "their types differ between processors"
    )]
    let bytes = |blocks: u64| blocks.saturating_mul(disk.f_frsize as u64);
    #[allow(
        clippy::unnecessary_cast,
        reason = "their types differ between processors"
    )]
    let in_memory = disk.f_type as i64 == libc::TMPFS_MAGIC as i64;
    told.then(|| Disk {
        id,
        size: bytes(disk.f_blocks),
        free: bytes(disk.f_bavail),
        in_memory,
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn disk_of(_folder: &Path) -> Option<Disk> {
    None
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;
    use crate::process_group::{ProcessGroup, group_alive, isolate, session_alive};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    /// A command in a session of its own, killed with its group when the test ends.
    fn start(script: &str, dir: &Path) -> ((tokio::process::Child, ProcessGroup), u32) {
        let made = std::process::Command::new("mkfifo")
            .arg(dir.join("go"))
            .status();
        assert!(made.unwrap().success());
        let mut command = tokio::process::Command::new("sh");
        command.args(["-c", script]).current_dir(dir);
        isolate(&mut command);
        let child = command.kill_on_drop(true).spawn().unwrap();
        let (group, pid) = (ProcessGroup::of(&child), child.id().unwrap());
        ((child, group), pid)
    }

    /// A folder beside the test itself: `/tmp` can be in memory, and what goes
    /// there isn't counted on Linux.
    fn folder() -> tempfile::TempDir {
        let test = std::env::current_exe().unwrap();
        tempfile::tempdir_in(test.parent().unwrap()).unwrap()
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "never: {what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// A file, and how many bytes each byte of it takes.
    type Takes = (PathBuf, u64);

    /// A disk of which a test says how much is left, less what is in `big` in the
    /// folders it is given, and how often that was asked. Once it was, each of
    /// them has a `looked`.
    #[derive(Clone, Default)]
    struct Space(Arc<(AtomicU64, AtomicUsize, Vec<Takes>)>);

    impl Space {
        fn with(free: u64) -> Self {
            Self::less(free, &[])
        }

        fn less(free: u64, folders: &[&Path]) -> Self {
            let files = folders.iter().map(|folder| (folder.join("big"), 1));
            Self(Arc::new((free.into(), 0.into(), files.collect())))
        }

        /// Less half of what [`rewrites`] has written in `folder`.
        fn less_half(free: u64, folder: &Path) -> Self {
            let files = vec![(folder.join("count"), 500_000)];
            Self(Arc::new((free.into(), 0.into(), files)))
        }

        fn leave(&self, free: u64) {
            self.0.0.store(free, Ordering::SeqCst);
        }

        fn look(&self) -> Disk {
            self.0.1.fetch_add(1, Ordering::SeqCst);
            let size = |file: &Path| std::fs::metadata(file).map_or(0, |about| about.len());
            let taken: u64 = self.0.2.iter().map(|(file, by)| size(file) * by).sum();
            let free = self.0.0.load(Ordering::SeqCst).saturating_sub(taken);
            for (file, _) in &self.0.2 {
                let _ = std::fs::write(file.with_file_name("looked"), "");
            }
            Disk {
                id: 1,
                size: 1,
                free,
                in_memory: false,
            }
        }

        fn guard(&self) -> DiskGuard {
            let disk = self.clone();
            DiskGuard::new(move |_| Some(disk.look()))
        }

        /// The guard has acted on what is left now.
        async fn looked_at(&self) {
            let from = self.0.1.load(Ordering::SeqCst);
            until("it looks", || self.0.1.load(Ordering::SeqCst) >= from + 3).await;
        }
    }

    /// The command has made `file`.
    async fn made(dir: &Path, file: &str) {
        until(file, || dir.join(file).exists()).await;
    }

    /// Waits without doing anything, which a loop that sleeps doesn't.
    const WAIT_FOR_GO: &str = "read -r _ < go";

    fn go(dir: &Path) {
        std::fs::write(dir.join("go"), "\n").unwrap();
    }

    /// Writes `count` files' worth of 1 MB to `big`, without a program of its
    /// own for each.
    fn writes(count: usize) -> String {
        format!(
            "i=0; while [ $i -lt {count} ]; do printf '%01000000d' 0; i=$((i+1)); sleep 0.02; done > big"
        )
    }

    const GB: u64 = 1_000_000_000;

    /// Little is left, and the command wrote nothing: the space went elsewhere,
    /// or was gone before.
    #[tokio::test]
    async fn a_command_that_did_not_take_the_space_goes_on() {
        let dir = folder();
        let disk = Space::with(200 * GB);
        let (_child, pid) = start("sleep 600", dir.path());
        let watch = disk.guard().watch(pid, [dir.path().into()]);
        disk.looked_at().await;
        for left in [15 * GB, 9 * GB, GB, 0] {
            disk.leave(left);
            disk.looked_at().await;
            assert_eq!(watch.filled(), None, "with {left} bytes left");
        }
        assert!(group_alive(pid));
    }

    /// On a disk that was nearly full before, a command may write, up to half
    /// of what was left.
    #[tokio::test]
    async fn a_command_runs_on_a_disk_that_is_nearly_full() {
        let dir = folder();
        let disk = Space::less(60_000_000, &[dir.path()]);
        let script = format!("{WAIT_FOR_GO}; {}; touch done; sleep 600", writes(20));
        let (_child, pid) = start(&script, dir.path());
        let watch = disk.guard().watch(pid, [dir.path().into()]);
        disk.looked_at().await;
        go(dir.path());
        made(dir.path(), "done").await;
        disk.looked_at().await;
        assert_eq!(watch.filled(), None, "more than half is left");
        disk.leave(49_000_000);
        until("it is stopped", || watch.filled().is_some()).await;
        let filled = watch.filled().unwrap();
        assert_eq!(filled.free, 29_000_000);
        assert!(filled.written >= Some(16_000_000), "{filled:?}");
    }

    /// The one that took more is stopped, and the other goes on.
    #[tokio::test]
    async fn only_the_command_that_took_most_is_stopped() {
        let dirs = [folder(), folder()];
        let disk = Space::less(60_000_000, &[dirs[0].path(), dirs[1].path()]);
        let guard = disk.guard();
        let started = [8, 30].map(|count| {
            let dir = &dirs[usize::from(count == 30)];
            let script = format!("{WAIT_FOR_GO}; {}; touch done; sleep 600", writes(count));
            let (child, pid) = start(&script, dir.path());
            (child, pid, guard.watch(pid, ["/a".into(), "/b".into()]))
        });
        disk.looked_at().await;
        go(dirs[0].path());
        made(dirs[0].path(), "done").await;
        disk.looked_at().await;
        go(dirs[1].path());
        until("one is stopped", || started[1].2.filled().is_some()).await;
        disk.looked_at().await;
        disk.looked_at().await;
        assert_eq!(started[0].2.filled(), None);
        assert!(group_alive(started[0].1));
    }

    /// Two are busy as the space goes, and nothing says who took it. One is
    /// stopped. The space it took stays gone, which isn't the other's doing.
    #[tokio::test]
    async fn the_others_are_measured_anew_after_a_stop() {
        let dirs = [folder(), folder()];
        let disk = Space::with(60_000_000);
        let guard = disk.guard();
        let busy = "cat /dev/zero > /dev/null";
        let started = dirs.each_ref().map(|dir| {
            let (child, pid) = start(busy, dir.path());
            (child, guard.watch(pid, ["/a".into(), "/b".into()]))
        });
        let stopped = || started.iter().filter(|s| s.1.filled().is_some()).count();
        disk.looked_at().await;
        let mut left = 14_900_000;
        let deadline = Instant::now() + Duration::from_secs(30);
        while stopped() == 0 {
            assert!(Instant::now() < deadline, "never: one is stopped");
            // It goes on going, should they be slow to start.
            left -= left / 100;
            disk.leave(left);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // Long enough for the other to be seen busy.
        for _ in 0..4 {
            disk.looked_at().await;
        }
        assert_eq!(stopped(), 1);
    }

    /// Little is left, but no more goes while it writes the same file again and
    /// again and keeps the kernel busy.
    #[tokio::test]
    async fn a_command_that_takes_no_space_goes_on() {
        for left in [29_000_000, 10_000_000] {
            let dir = folder();
            let disk = Space::with(60_000_000);
            let script =
                format!("{WAIT_FOR_GO}; while :; do printf '%01000000d' 0 > same; cat same; done");
            let (_child, pid) = start(&format!("({script}) > /dev/null"), dir.path());
            let watch = disk.guard().watch(pid, [dir.path().into()]);
            disk.looked_at().await;
            disk.leave(left);
            // Long enough to see that it wasn't busy as the space went.
            disk.looked_at().await;
            disk.looked_at().await;
            go(dir.path());
            for _ in 0..4 {
                disk.looked_at().await;
            }
            assert_eq!(watch.filled(), None, "with {left} bytes left");
        }
    }

    /// Each time it builds, it deletes what it built before. Then something else
    /// takes most of the space.
    #[tokio::test]
    async fn a_command_that_builds_again_and_again_goes_on() {
        let dir = folder();
        let disk = Space::less(60_000_000, &[dir.path()]);
        let script = format!(
            "{WAIT_FOR_GO}; for n in 1 2 3 4 5 6; do rm -f big; sleep 0.3; {}; sleep 0.3; done; \
             touch done; sleep 600",
            writes(8)
        );
        let (_child, pid) = start(&script, dir.path());
        let watch = disk.guard().watch(pid, [dir.path().into()]);
        disk.looked_at().await;
        // Short of what was free at first, so that Koda counts all the time.
        disk.leave(58_000_000);
        disk.looked_at().await;
        go(dir.path());
        made(dir.path(), "done").await;
        disk.leave(37_000_000);
        disk.looked_at().await;
        disk.looked_at().await;
        assert_eq!(watch.filled(), None);
    }

    /// Writes 1 MB to the same file again and again, and adds a byte to `count`
    /// each time, `most` at most.
    fn rewrites(most: usize) -> String {
        format!(
            "{WAIT_FOR_GO}; i=0; while :; do printf '%01000000d' 0 > same; \
             if [ $i -lt {most} ]; then printf x >> count; i=$((i+1)); fi; done"
        )
    }

    /// Something else takes half as much as it writes meanwhile.
    #[tokio::test]
    async fn a_command_that_rewrites_a_file_is_not_stopped_for_a_download() {
        let dir = folder();
        let disk = Space::less_half(60_000_000, dir.path());
        let (_child, pid) = start(&rewrites(86), dir.path());
        let watch = disk.guard().watch(pid, [dir.path().into()]);
        disk.looked_at().await;
        go(dir.path());
        let count = dir.path().join("count");
        until("17 MB are left", || {
            std::fs::metadata(&count).is_ok_and(|about| about.len() == 86)
        })
        .await;
        disk.looked_at().await;
        assert_eq!(watch.filled(), None);
    }

    /// It was there first, and writes twice as much as the one that fills the
    /// disk.
    #[tokio::test]
    async fn a_command_that_rewrites_a_file_is_not_stopped_for_another() {
        let dirs = [folder(), folder()];
        let disk = Space::less(60_000_000, &[dirs[1].path()]);
        let guard = disk.guard();
        let (_first, pid) = start(&rewrites(1_000), dirs[0].path());
        let rewriter = guard.watch(pid, ["/a".into()]);
        let count = dirs[0].path().join("count");
        std::fs::write(&count, "").unwrap();
        let script = format!(
            "{WAIT_FOR_GO}; i=0; while [ $i -lt 100 ]; do \
             while [ $(wc -c < '{}') -le $i ]; do sleep 0.01; done; \
             printf '%0500000d' 0; i=$((i+1)); done > big; sleep 600",
            count.display()
        );
        let (_second, pid) = start(&script, dirs[1].path());
        let fills = guard.watch(pid, ["/a".into()]);
        disk.looked_at().await;
        go(dirs[1].path());
        go(dirs[0].path());
        until("one is stopped", || {
            fills.filled().is_some() || rewriter.filled().is_some()
        })
        .await;
        disk.looked_at().await;
        assert_eq!(rewriter.filled(), None);
        assert!(fills.filled().is_some());
    }

    /// It fills the disk, and writes as much to another that has room.
    #[tokio::test]
    async fn a_command_that_writes_to_two_disks_is_stopped() {
        let dirs = [folder(), folder()];
        let small = Space::less(60_000_000, &[dirs[0].path()]);
        let large = Space::less(900 * GB, &[dirs[1].path()]);
        let (here, there) = (small.clone(), large.clone());
        let guard = DiskGuard::new(move |folder| {
            if folder == Path::new("/small") {
                return Some(here.look());
            }
            Some(Disk {
                id: 2,
                size: 2,
                ..there.look()
            })
        });
        let other = dirs[1].path().join("big");
        let script = format!(
            "{WAIT_FOR_GO}; i=0; while [ $i -lt 100 ]; do printf '%01000000d' 0; i=$((i+1)); \
             sleep 0.05; done | tee '{}' > big; sleep 600",
            other.display()
        );
        let (_child, pid) = start(&script, dirs[0].path());
        let watch = guard.watch(pid, ["/small".into(), "/large".into()]);
        small.looked_at().await;
        large.looked_at().await;
        go(dirs[0].path());
        until("it is stopped", || watch.filled().is_some()).await;
    }

    /// As much goes from another disk that it can write, but not by its doing.
    #[tokio::test]
    async fn a_command_is_stopped_though_another_disk_fills_too() {
        let dir = folder();
        let small = Space::less(60_000_000, &[dir.path()]);
        let large = Space::less(900 * GB, &[dir.path()]);
        let (here, there) = (small.clone(), large.clone());
        let guard = DiskGuard::new(move |folder| {
            if folder == Path::new("/small") {
                return Some(here.look());
            }
            Some(Disk {
                id: 2,
                size: 2,
                ..there.look()
            })
        });
        let script = format!(
            "{WAIT_FOR_GO}; cat /dev/zero > /dev/null & {}; wait",
            writes(60)
        );
        let (_child, pid) = start(&script, dir.path());
        let watch = guard.watch(pid, ["/small".into(), "/large".into()]);
        small.looked_at().await;
        large.looked_at().await;
        go(dir.path());
        until("it is stopped", || watch.filled().is_some()).await;
    }

    /// The writer started with less space and may take more of it, and the busy
    /// one isn't stopped in its place.
    #[tokio::test]
    async fn a_busy_command_is_not_stopped_for_what_another_took() {
        let dirs = [folder(), folder()];
        let disk = Space::less(60_000_000, &[dirs[1].path()]);
        let guard = disk.guard();
        let busy = format!("{WAIT_FOR_GO}; cat /dev/zero > /dev/null");
        let (_busy, pid) = start(&busy, dirs[0].path());
        let busy = guard.watch(pid, ["/a".into()]);
        disk.looked_at().await;
        disk.leave(24_000_000);
        disk.looked_at().await;
        disk.looked_at().await;
        go(dirs[0].path());
        let script = format!("{WAIT_FOR_GO}; {}; touch done; sleep 600", writes(10));
        let (_writer, pid) = start(&script, dirs[1].path());
        let writer = guard.watch(pid, ["/a".into()]);
        disk.looked_at().await;
        go(dirs[1].path());
        made(dirs[1].path(), "done").await;
        for _ in 0..3 {
            disk.looked_at().await;
        }
        assert_eq!((busy.filled(), writer.filled()), (None, None));
    }

    /// What it writes goes to one disk, while something else fills the other.
    #[tokio::test]
    async fn a_command_that_writes_to_another_disk_goes_on() {
        let dir = folder();
        let other = Space::less(900 * GB, &[dir.path()]);
        // Goes as fast as the command writes, and then some.
        let big = dir.path().join("big");
        let looks = Arc::new(AtomicUsize::new(0));
        let (theirs, seen) = (other.clone(), looks.clone());
        let guard = DiskGuard::new(move |folder| {
            if folder == Path::new("/project") {
                return Some(Disk {
                    id: 2,
                    size: 2,
                    ..theirs.look()
                });
            }
            seen.fetch_add(1, Ordering::SeqCst);
            let written = std::fs::metadata(&big).map_or(0, |about| about.len());
            let free = 60_000_000_u64.saturating_sub(written);
            Some(Disk {
                id: 1,
                size: 1,
                free,
                in_memory: false,
            })
        });
        let script = format!("{WAIT_FOR_GO}; {}; touch done; sleep 600", writes(52));
        let (_child, pid) = start(&script, dir.path());
        let watch = guard.watch(pid, ["/project".into(), "/tmp".into()]);
        other.looked_at().await;
        go(dir.path());
        made(dir.path(), "done").await;
        let from = looks.load(Ordering::SeqCst);
        until("it looks", || looks.load(Ordering::SeqCst) >= from + 3).await;
        other.looked_at().await;
        assert_eq!(watch.filled(), None);
    }

    /// A program that left the command's session is counted and stopped with it,
    /// also when what started it was gone before space ran low.
    #[tokio::test]
    async fn a_program_in_a_session_of_its_own_is_stopped_too() {
        let dir = folder();
        let disk = Space::less(60_000_000, &[dir.path()]);
        // The program with a session of its own writes its id, then the file.
        let away = "use POSIX; POSIX::setsid(); open(P, \">pid\"); print P $$; close P; \
                    select(undef, undef, undef, 0.05) until -e \"begin\"; \
                    open(B, \">big\"); \
                    for (1..40) { syswrite(B, \"x\" x 1000000); select(undef, undef, undef, 0.02) } \
                    sleep 600";
        let script = format!(
            "sh -c 'perl -e '\"'\"'{away}'\"'\"' & while [ ! -e left ]; do sleep 0.05; done'; \
             touch gone; sleep 600"
        );
        let (_child, pid) = start(&script, dir.path());
        let watch = disk.guard().watch(pid, [dir.path().into()]);
        let id = || {
            let id = std::fs::read_to_string(dir.path().join("pid")).ok()?;
            id.parse::<u32>().ok()
        };
        until("it runs", || id().is_some()).await;
        let away = id().unwrap();
        disk.looked_at().await;
        disk.looked_at().await;
        std::fs::write(dir.path().join("left"), "").unwrap();
        made(dir.path(), "gone").await;
        disk.looked_at().await;
        std::fs::write(dir.path().join("begin"), "").unwrap();
        until("it is stopped", || watch.filled().is_some()).await;
        until("the one that left is gone", || !session_alive(away)).await;
    }

    /// A program that starts its worker again when it ends, each in a session of
    /// its own, leaves none behind.
    #[test]
    fn a_program_that_starts_its_worker_again_is_stopped_with_it() {
        let dir = folder();
        let script = "use POSIX; while (1) { my $worker = fork(); \
                      if (!$worker) { POSIX::setsid(); open(P, \">>ids\"); print P \"$$\\n\"; \
                      close P; exec \"sleep\", \"600\" } waitpid($worker, 0) }";
        for round in 0..20 {
            let mut command = std::process::Command::new("perl");
            command.args(["-e", script]).current_dir(dir.path());
            // SAFETY: setsid is async-signal-safe.
            unsafe {
                std::os::unix::process::CommandExt::pre_exec(&mut command, || {
                    libc::setsid();
                    Ok(())
                });
            }
            let mut child = command.spawn().unwrap();
            let mut tree = ProcessTree::new(child.id());
            let ids = || std::fs::read_to_string(dir.path().join("ids")).unwrap_or_default();
            let deadline = Instant::now() + Duration::from_secs(30);
            while ids().lines().count() == 0 {
                assert!(Instant::now() < deadline, "no worker");
                std::thread::sleep(Duration::from_millis(5));
            }
            tree.usage(Duration::ZERO);
            tree.kill();
            child.wait().unwrap();
            for id in ids().lines() {
                assert!(!session_alive(id.parse().unwrap()), "round {round}: {id}");
            }
            std::fs::remove_file(dir.path().join("ids")).unwrap();
        }
    }

    /// What goes into a pipe takes no space on a disk.
    #[tokio::test]
    async fn a_command_that_writes_into_a_pipe_goes_on() {
        let dir = folder();
        let disk = Space::with(60_000_000);
        let script = format!(
            "{WAIT_FOR_GO}; while :; do head -c 10000000 /dev/zero; touch done; done | cat > /dev/null"
        );
        let (_child, pid) = start(&script, dir.path());
        let watch = disk.guard().watch(pid, [dir.path().into()]);
        disk.looked_at().await;
        go(dir.path());
        made(dir.path(), "done").await;
        for left in [50_000_000, 40_000_000, 29_000_000, 20_000_000] {
            disk.leave(left);
            disk.looked_at().await;
        }
        assert_eq!(watch.filled(), None);
    }

    /// Nobody has asked yet whether it still runs, and it has taken enough.
    #[tokio::test]
    async fn a_command_that_has_ended_is_not_blamed() {
        let dir = folder();
        let disk = Space::less(60_000_000, &[dir.path()]);
        let script = format!("{WAIT_FOR_GO}; {}", writes(20));
        let (_child, pid) = start(&script, dir.path());
        let watch = disk.guard().watch(pid, [dir.path().into()]);
        disk.looked_at().await;
        go(dir.path());
        until("it has ended", || !session_alive(pid)).await;
        disk.looked_at().await;
        disk.leave(49_000_000);
        disk.looked_at().await;
        disk.looked_at().await;
        assert_eq!(watch.filled(), None);
    }

    /// What each of these programs wrote is known only until it ends on macOS.
    /// Every 10 MB it waits until the guard has looked.
    #[tokio::test]
    async fn a_loop_of_short_programs_is_stopped() {
        let dir = folder();
        let disk = Space::less(60_000_000, &[dir.path()]);
        let script = format!(
            "{WAIT_FOR_GO}; printf '%0100000d' 0 > a; i=0; \
             while :; do cat a >> big; i=$((i+1)); \
             if [ $((i % 100)) = 0 ]; then rm -f looked; while [ ! -e looked ]; do :; done; fi; \
             done"
        );
        let (_child, pid) = start(&script, dir.path());
        let watch = disk.guard().watch(pid, [dir.path().into()]);
        disk.looked_at().await;
        go(dir.path());
        until("it is stopped", || watch.filled().is_some()).await;
        until("it is gone", || !group_alive(pid)).await;
    }

    /// A folder whose drive doesn't answer doesn't keep the others from being
    /// looked at, nor a command from being started.
    #[tokio::test]
    async fn a_drive_that_does_not_answer_holds_up_nothing_else() {
        let dir = folder();
        let disk = Space::with(200 * GB);
        let (answer, answers) = std::sync::mpsc::channel::<()>();
        let (answers, asked) = (Mutex::new(answers), disk.clone());
        let guard = DiskGuard::new(move |folder| {
            if folder == Path::new("/dead") {
                let _ = lock(&answers).recv();
                return None;
            }
            Some(asked.look())
        });
        let (_child, pid) = start("sleep 600", dir.path());
        let _first = guard.watch(pid, ["/dead".into(), "/alive".into()]);
        disk.looked_at().await;
        let _second = guard.watch(pid, ["/dead".into(), "/alive".into()]);
        disk.looked_at().await;
        drop(answer);
    }

    /// Nothing is looked at once no command runs.
    #[tokio::test]
    async fn the_guard_rests_when_nothing_runs() {
        let dir = folder();
        let guard = Space::with(200 * GB).guard();
        let (_child, pid) = start("sleep 600", dir.path());
        let watch = guard.watch(pid, ["/a".into(), "/b".into()]);
        assert_eq!(lock(&guard.0.folders).len(), 2);
        drop(watch);
        until("its threads end", || lock(&guard.0.folders).is_empty()).await;
    }

    #[test]
    fn the_real_disk_says_what_is_free() {
        let dir = folder();
        assert!(disk_of(dir.path()).is_some_and(|disk| disk.free > 0));
        assert_eq!(disk_of(&dir.path().join("missing")), None);
    }
}
