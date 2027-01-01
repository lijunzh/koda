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
//! Koda's: a download elsewhere doesn't stop a dev server.
//!
//! - **It wrote at least half of what went,** and a tenth of the limit. Koda
//!   starts to count at twice the limit.
//! - **Or nothing explains what went,** and half of the limit is gone as well.
//!   It is then the command that keeps the kernel busiest. macOS forgets what a
//!   process wrote when it ends, so a loop that runs `cat` over and over is
//!   found only this way. So is a command that filled a small disk between two
//!   looks, and on Linux one that fills a file system in memory.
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
/// [`PLENTY`].
const CALM: Duration = Duration::from_secs(1);
const CLOSE: Duration = Duration::from_millis(250);
const PLENTY: u64 = 4 * LIMIT;

/// How busy a command has to keep the kernel to be taken for the one that fills
/// the disk: this part of the time, over at least [`BUSY_FOR`].
const BUSY: f64 = 0.1;
const BUSY_FOR: Duration = Duration::from_secs(1);

/// Why a command was stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskFilled {
    /// The bytes that were left.
    pub free: u64,
    /// The bytes the command had written since space ran low, where that is
    /// known. Otherwise it is only the likeliest to have filled the disk.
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
    /// A number that no other disk has.
    pub id: u64,
    /// The bytes that are free.
    pub free: u64,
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

#[derive(Default)]
struct Folder {
    /// The disk it was on when last looked at.
    disk: Option<u64>,
    entries: Vec<Entry>,
}

/// A command as one folder's thread sees it.
struct Entry {
    command: Weak<Watched>,
    /// The most that was free while it ran.
    most: u64,
    /// What it has done since space began to run low.
    count: Option<Count>,
}

struct Count {
    /// What was free, and what the command had written, at the start.
    free: u64,
    written: u64,
    /// When the kernel's time was last noted, and how much it was.
    noted: (Instant, Duration),
    /// The part of the time since the note before that it kept the kernel busy.
    busy: f64,
}

impl Count {
    fn start(usage: Usage, free: u64) -> Self {
        Self {
            free,
            written: usage.written,
            noted: (Instant::now(), usage.kernel),
            busy: 0.0,
        }
    }

    /// The bytes it has written since the start.
    fn written(&mut self, usage: Usage) -> u64 {
        let (at, before) = self.noted;
        let passed = at.elapsed();
        if passed >= BUSY_FOR {
            self.busy = usage.kernel.saturating_sub(before).div_duration_f64(passed);
            self.noted = (Instant::now(), usage.kernel);
        }
        usage.written.saturating_sub(self.written)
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
                    let (disk, entries) = (None, vec![entry]);
                    watched.insert(folder, Folder { disk, entries });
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
            let Some(Disk { id, free }) = disk else {
                let _ = self.added.wait_timeout(folders, CALM);
                continue;
            };
            here.disk = Some(id);
            if let Some((command, filled)) = filling(&mut here.entries, free) {
                // The space stays taken: the others are measured from here, in
                // all folders on this disk.
                let on_it = folders.values_mut().filter(|other| other.disk == Some(id));
                for entry in on_it.flat_map(|other| &mut other.entries) {
                    entry.most = 0;
                    entry.count = None;
                }
                drop(folders);
                command.stop(filled);
                continue;
            }
            let pause = if free < PLENTY { CLOSE } else { CALM };
            let _ = self.added.wait_timeout(folders, pause);
        }
    }
}

/// The command that is to be stopped with `free` bytes left, if one is, and why.
fn filling(entries: &mut [Entry], free: u64) -> Option<(Arc<Watched>, DiskFilled)> {
    // The one that wrote most of what went, and the busiest one.
    let mut writer: Option<(Arc<Watched>, u64)> = None;
    let mut busiest: Option<(Arc<Watched>, f64)> = None;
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
        if calm {
            entry.count = None;
            continue;
        }
        // It may have ended without anyone having asked yet.
        if !usage.alive {
            continue;
        }
        let count = entry.count.get_or_insert_with(|| Count::start(usage, free));
        let written = count.written(usage);
        let (went, busy) = (count.free.saturating_sub(free), count.busy);
        if free < limit
            && written >= (went / 2).max(limit / 10)
            && writer.as_ref().is_none_or(|(_, most)| *most < written)
        {
            writer = Some((command.clone(), written));
        }
        if free < limit / 2 && busy >= BUSY && busiest.as_ref().is_none_or(|(_, most)| *most < busy)
        {
            busiest = Some((command, busy));
        }
    }
    let (command, written) = match (writer, busiest) {
        (Some((command, written)), _) => (command, Some(written)),
        (None, Some((command, _))) => (command, None),
        (None, None) => return None,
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
        if *over {
            return;
        }
        tracing::warn!("stopping command {}: {filled:?}", self.leader);
        // First, so that whoever sees it end finds out why.
        *lock(&self.filled) = Some(filled);
        lock(&self.tree).kill();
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
    let free = disk.f_bavail.saturating_mul(u64::from(disk.f_bsize));
    told.then_some(Disk { id, free })
}

/// The disk `folder` is on, and the bytes the user can still write there.
#[cfg(target_os = "linux")]
fn disk_of(folder: &Path) -> Option<Disk> {
    use std::os::unix::{ffi::OsStrExt as _, fs::MetadataExt as _};
    let id = std::fs::metadata(folder).ok()?.dev();
    let folder = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    // SAFETY: a struct of integers, for which zeros are a value.
    let mut disk: libc::statvfs64 = unsafe { std::mem::zeroed() };
    // SAFETY: a string that ends, and a struct to fill in, for the time of the call.
    let told = unsafe { libc::statvfs64(folder.as_ptr(), &raw mut disk) } == 0;
    #[allow(
        clippy::unnecessary_cast,
        reason = "its type differs between processors"
    )]
    let free = disk.f_bavail.saturating_mul(disk.f_frsize as u64);
    told.then_some(Disk { id, free })
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn disk_of(_folder: &Path) -> Option<Disk> {
    None
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;
    use crate::process_group::{ProcessGroup, group_alive, isolate, process_alive};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    /// A command in a session of its own, killed with its group when the test ends.
    fn start(script: &str, dir: &Path) -> ((tokio::process::Child, ProcessGroup), u32) {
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

    /// A disk of which a test says how much is left, and how often that was asked.
    #[derive(Clone, Default)]
    struct Space(Arc<(AtomicU64, AtomicUsize)>);

    impl Space {
        fn with(free: u64) -> Self {
            let disk = Self::default();
            disk.leave(free);
            disk
        }

        fn leave(&self, free: u64) {
            self.0.0.store(free, Ordering::SeqCst);
        }

        fn guard(&self) -> DiskGuard {
            let disk = self.clone();
            DiskGuard::new(move |_| {
                disk.0.1.fetch_add(1, Ordering::SeqCst);
                let free = disk.0.0.load(Ordering::SeqCst);
                Some(Disk { id: 0, free })
            })
        }

        /// The guard has acted on what is left now.
        async fn looked_at(&self) {
            let from = self.0.1.load(Ordering::SeqCst);
            until("it looks", || self.0.1.load(Ordering::SeqCst) >= from + 3).await;
        }
    }

    /// Writes `count` files' worth of 1 MB to `big`, without a program of its
    /// own for each.
    fn writes(count: usize) -> String {
        format!("i=0; while [ $i -lt {count} ]; do printf '%01000000d' 0; i=$((i+1)); done > big")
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
        let disk = Space::with(60_000_000);
        let script = format!(
            "while [ ! -e go ]; do sleep 0.05; done; {}; sleep 600",
            writes(20)
        );
        let (_child, pid) = start(&script, dir.path());
        let watch = disk.guard().watch(pid, [dir.path().into()]);
        disk.looked_at().await;
        disk.leave(59_000_000);
        disk.looked_at().await;
        std::fs::write(dir.path().join("go"), "").unwrap();
        let big = dir.path().join("big");
        until("it has written", || {
            std::fs::metadata(&big).is_ok_and(|about| about.len() == 20_000_000)
        })
        .await;
        disk.leave(40_000_000);
        disk.looked_at().await;
        assert_eq!(watch.filled(), None, "more than half is left");
        disk.leave(29_000_000);
        until("it is stopped", || watch.filled().is_some()).await;
        let filled = watch.filled().unwrap();
        assert_eq!(filled.free, 29_000_000);
        assert!(filled.written >= Some(20_000_000), "{filled:?}");
    }

    /// The one that wrote more is stopped. The other has written too, but the
    /// space is measured anew, though two folders are on the same disk.
    #[tokio::test]
    async fn only_the_command_that_wrote_most_is_stopped() {
        let disk = Space::with(60_000_000);
        let guard = disk.guard();
        let mut started = Vec::new();
        for count in [18, 20] {
            let dir = folder();
            let script = format!(
                "while [ ! -e go ]; do sleep 0.05; done; {}; sleep 600",
                writes(count)
            );
            let (child, pid) = start(&script, dir.path());
            let watch = guard.watch(pid, ["/a".into(), "/b".into()]);
            started.push((child, pid, watch, dir, count));
        }
        disk.looked_at().await;
        disk.leave(59_000_000);
        disk.looked_at().await;
        disk.looked_at().await;
        for (_, _, _, dir, count) in &started {
            std::fs::write(dir.path().join("go"), "").unwrap();
            let big = dir.path().join("big");
            until("it has written", || {
                std::fs::metadata(&big).is_ok_and(|about| about.len() == *count as u64 * 1_000_000)
            })
            .await;
        }
        // 34 MB went, of which either wrote more than half.
        disk.leave(25_000_000);
        until("one is stopped", || started[1].2.filled().is_some()).await;
        disk.looked_at().await;
        disk.looked_at().await;
        assert_eq!(started[0].2.filled(), None);
        assert!(group_alive(started[0].1));
    }

    /// A program that left the command's session is counted and stopped with it,
    /// also when what started it was gone before space ran low.
    #[tokio::test]
    async fn a_program_in_a_session_of_its_own_is_stopped_too() {
        let dir = folder();
        let disk = Space::with(60_000_000);
        // The program with a session of its own writes its id, then the file.
        let away = "use POSIX; POSIX::setsid(); open(P, \">pid\"); print P $$; close P; \
                    select(undef, undef, undef, 0.05) until -e \"go\"; \
                    open(B, \">big\"); for (1..20) { syswrite(B, \"x\" x 1000000) } sleep 600";
        let script = format!(
            "sh -c 'perl -e '\"'\"'{away}'\"'\"' & while [ ! -e left ]; do sleep 0.05; done'; \
             touch gone; sleep 600"
        );
        let (_child, pid) = start(&script, dir.path());
        let watch = disk.guard().watch(pid, [dir.path().into()]);
        let id = || {
            std::fs::read_to_string(dir.path().join("pid"))
                .ok()?
                .parse::<u32>()
                .ok()
        };
        until("it runs", || id().is_some()).await;
        let away = id().unwrap();
        disk.looked_at().await;
        tokio::time::sleep(CALM).await;
        disk.looked_at().await;
        std::fs::write(dir.path().join("left"), "").unwrap();
        until("what started it is gone", || {
            dir.path().join("gone").exists()
        })
        .await;
        disk.looked_at().await;
        disk.leave(59_000_000);
        disk.looked_at().await;
        std::fs::write(dir.path().join("go"), "").unwrap();
        let big = dir.path().join("big");
        until("it has written", || {
            std::fs::metadata(&big).is_ok_and(|about| about.len() == 20_000_000)
        })
        .await;
        disk.leave(20_000_000);
        until("it is stopped", || watch.filled().is_some()).await;
        until("the one that left is gone", || !process_alive(away)).await;
    }

    /// What goes into a pipe takes no space on a disk.
    #[tokio::test]
    async fn a_command_that_writes_into_a_pipe_goes_on() {
        let dir = folder();
        let disk = Space::with(60_000_000);
        let script = "while [ ! -e go ]; do sleep 0.05; done; \
                      head -c 100000000 /dev/zero | cat > /dev/null; touch done; sleep 600";
        let (_child, pid) = start(script, dir.path());
        let watch = disk.guard().watch(pid, [dir.path().into()]);
        disk.looked_at().await;
        disk.leave(59_000_000);
        disk.looked_at().await;
        disk.looked_at().await;
        std::fs::write(dir.path().join("go"), "").unwrap();
        until("it has written", || dir.path().join("done").exists()).await;
        disk.leave(29_000_000);
        disk.looked_at().await;
        disk.looked_at().await;
        assert_eq!(watch.filled(), None);
    }

    /// Nobody has asked yet whether it still runs, and it has written enough.
    #[tokio::test]
    async fn a_command_that_has_ended_is_not_blamed() {
        let dir = folder();
        let disk = Space::with(60_000_000);
        let script = format!(
            "while [ ! -e go ]; do sleep 0.05; done; {}; touch done; \
             while [ ! -e end ]; do sleep 0.05; done",
            writes(20)
        );
        let (_child, pid) = start(&script, dir.path());
        let watch = disk.guard().watch(pid, [dir.path().into()]);
        disk.looked_at().await;
        disk.leave(59_000_000);
        disk.looked_at().await;
        disk.looked_at().await;
        std::fs::write(dir.path().join("go"), "").unwrap();
        until("it has written", || dir.path().join("done").exists()).await;
        disk.looked_at().await;
        std::fs::write(dir.path().join("end"), "").unwrap();
        until("it has ended", || !crate::process_group::session_alive(pid)).await;
        disk.leave(20_000_000);
        disk.looked_at().await;
        disk.looked_at().await;
        assert_eq!(watch.filled(), None);
    }

    /// What each of these programs wrote is known only until it ends on macOS.
    #[tokio::test]
    async fn a_loop_of_short_programs_is_stopped() {
        let dir = folder();
        let big = dir.path().join("big");
        let script = "printf '%0100000d' 0 > a; i=0; \
                      while [ $i -lt 5000 ]; do cat a >> big; i=$((i+1)); done; sleep 600";
        let (_child, pid) = start(script, dir.path());
        let grown = big.clone();
        let guard = DiskGuard::new(move |_| {
            let taken = std::fs::metadata(&grown).map_or(0, |about| about.len());
            let free = 60_000_000_u64.saturating_sub(taken);
            Some(Disk { id: 0, free })
        });
        let watch = guard.watch(pid, [dir.path().into()]);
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
            asked.0.1.fetch_add(1, Ordering::SeqCst);
            let free = asked.0.0.load(Ordering::SeqCst);
            Some(Disk { id: 0, free })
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
