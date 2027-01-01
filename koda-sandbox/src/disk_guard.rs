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
//!   found only this way, and so is a command that filled a small disk between
//!   two looks.
//!
//! Stopping a command doesn't bring the space back, so the others are measured
//! from what is free then.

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

/// `9.6 GB`, `120 MB`.
fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1_000_000_000 => format!("{:.1} GB", b as f64 / 1e9),
        b => format!("{} MB", b / 1_000_000),
    }
}

/// Tells the bytes that are free in a folder; `None` where that can't be told.
type FreeSpace = dyn Fn(&Path) -> Option<u64> + Send + Sync;

/// Watches the commands it is given ([`Self::watch`]).
#[derive(Clone)]
pub struct DiskGuard(Arc<Inner>);

struct Inner {
    free: Box<FreeSpace>,
    /// What runs, by the folders it can write. Each folder has a thread of its
    /// own, as long as a command is listed: a drive that doesn't answer holds
    /// up only its own.
    folders: Mutex<HashMap<PathBuf, Vec<Entry>>>,
    /// A command was added.
    added: Condvar,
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
    tree: ProcessTree,
    /// What was free, and what the command had written, at the start.
    free: u64,
    written: u64,
    /// When the kernel's time was last noted, and how much it was.
    noted: (Instant, Duration),
    /// The part of the time since the note before that it kept the kernel busy.
    busy: f64,
}

impl Count {
    fn start(leader: u32, free: u64) -> Self {
        let mut tree = ProcessTree::new(leader);
        let Usage { written, kernel } = tree.usage();
        Self {
            tree,
            free,
            written,
            noted: (Instant::now(), kernel),
            busy: 0.0,
        }
    }

    /// The bytes it has written since the start.
    fn look(&mut self) -> u64 {
        let Usage { written, kernel } = self.tree.usage();
        let (at, before) = self.noted;
        if at.elapsed() >= BUSY_FOR {
            self.busy = kernel.saturating_sub(before).div_duration_f64(at.elapsed());
            self.noted = (Instant::now(), kernel);
        }
        written.saturating_sub(self.written)
    }
}

struct Watched {
    leader: u32,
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
        static SHARED: LazyLock<DiskGuard> = LazyLock::new(|| DiskGuard::new(free_space));
        SHARED.clone()
    }
}

impl DiskGuard {
    /// A guard that asks `free` how many bytes a folder's disk has left.
    pub fn new(free: impl Fn(&Path) -> Option<u64> + Send + Sync + 'static) -> Self {
        Self(Arc::new(Inner {
            free: Box::new(free),
            folders: Mutex::default(),
            added: Condvar::new(),
        }))
    }

    /// Watch the command whose session `leader` leads
    /// ([`crate::process_group::isolate`]), which can write in `folders`.
    pub fn watch(&self, leader: u32, folders: impl IntoIterator<Item = PathBuf>) -> DiskWatch {
        let command = Arc::new(Watched {
            leader,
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
            if let Some(entries) = watched.get_mut(&folder) {
                entries.push(entry);
                continue;
            }
            let (guard, of) = (self.0.clone(), folder.clone());
            let thread = std::thread::Builder::new().name("disk-guard".into());
            match thread.spawn(move || guard.look_after(&of)) {
                Ok(_) => drop(watched.insert(folder, vec![entry])),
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
            let free = (self.free)(folder);
            let mut folders = lock(&self.folders);
            let Some(entries) = folders.get_mut(folder) else {
                return;
            };
            entries.retain(|entry| entry.command.upgrade().is_some_and(|c| c.runs()));
            if entries.is_empty() {
                folders.remove(folder);
                return;
            }
            let Some(free) = free else {
                let _ = self.added.wait_timeout(folders, CALM);
                continue;
            };
            if let Some((command, filled, tree)) = filling(entries, free) {
                // The space stays taken: the others are measured from here,
                // in the folders that are on the same disk too.
                for entry in folders.values_mut().flatten() {
                    entry.most = 0;
                    entry.count = None;
                }
                drop(folders);
                command.stop(filled, tree);
                continue;
            }
            let pause = if free < PLENTY { CLOSE } else { CALM };
            let _ = self.added.wait_timeout(folders, pause);
        }
    }
}

/// The command that is to be stopped with `free` bytes left, if one is, with
/// the reason and its processes.
fn filling(entries: &mut [Entry], free: u64) -> Option<(Arc<Watched>, DiskFilled, ProcessTree)> {
    // The one that wrote most of what went, and the busiest one.
    let mut writer: Option<(usize, u64)> = None;
    let mut busiest: Option<(usize, f64)> = None;
    for (at, entry) in entries.iter_mut().enumerate() {
        let Some(command) = entry.command.upgrade() else {
            continue;
        };
        entry.most = entry.most.max(free);
        let limit = LIMIT.min(entry.most / 2);
        // Counting starts early, so that there is something to go by.
        if free >= 2 * limit {
            entry.count = None;
            continue;
        }
        let count = entry
            .count
            .get_or_insert_with(|| Count::start(command.leader, free));
        let written = count.look();
        let went = count.free.saturating_sub(free);
        if free < limit
            && written >= (went / 2).max(limit / 10)
            && writer.is_none_or(|(_, most)| most < written)
        {
            writer = Some((at, written));
        }
        if free < limit / 2
            && count.busy >= BUSY
            && busiest.is_none_or(|(_, most)| most < count.busy)
        {
            busiest = Some((at, count.busy));
        }
    }
    let (at, written) = match (writer, busiest) {
        (Some((at, written)), _) => (at, Some(written)),
        (None, Some((at, _))) => (at, None),
        (None, None) => return None,
    };
    let entry = &mut entries[at];
    Some((
        entry.command.upgrade()?,
        DiskFilled { free, written },
        entry.count.take()?.tree,
    ))
}

impl Watched {
    /// Whether it still runs, and isn't being stopped.
    fn runs(&self) -> bool {
        self.over.try_lock().is_ok_and(|over| !*over)
    }

    /// Kill it with all it started, and keep the reason.
    fn stop(&self, filled: DiskFilled, mut tree: ProcessTree) {
        let mut over = lock(&self.over);
        if *over {
            return;
        }
        tracing::warn!("stopping command {}: {filled:?}", self.leader);
        // First, so that whoever sees it end finds out why.
        *lock(&self.filled) = Some(filled);
        tree.kill();
        *over = true;
    }
}

/// The bytes the user can still write in `folder`. Not `statvfs`, which counts
/// blocks in 32 bits on macOS: a drive of over 16 TB could look full.
#[cfg(target_os = "macos")]
fn free_space(folder: &Path) -> Option<u64> {
    let folder = c_path(folder)?;
    // SAFETY: a struct of integers, for which zeros are a value.
    let mut disk: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: a string that ends, and a struct to fill in, for the time of the call.
    let told = unsafe { libc::statfs(folder.as_ptr(), &raw mut disk) } == 0;
    told.then(|| disk.f_bavail.saturating_mul(u64::from(disk.f_bsize)))
}

/// The bytes the user can still write in `folder`.
#[cfg(target_os = "linux")]
fn free_space(folder: &Path) -> Option<u64> {
    let folder = c_path(folder)?;
    // SAFETY: a struct of integers, for which zeros are a value.
    let mut disk: libc::statvfs64 = unsafe { std::mem::zeroed() };
    // SAFETY: a string that ends, and a struct to fill in, for the time of the call.
    let told = unsafe { libc::statvfs64(folder.as_ptr(), &raw mut disk) } == 0;
    #[allow(
        clippy::unnecessary_cast,
        reason = "its type differs between processors"
    )]
    told.then(|| disk.f_bavail.saturating_mul(disk.f_frsize as u64))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn c_path(path: &Path) -> Option<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt as _;
    std::ffi::CString::new(path.as_os_str().as_bytes()).ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn free_space(_folder: &Path) -> Option<u64> {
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

    async fn until(what: &str, done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "never: {what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// A disk of which a test says how much is left, and how often that was asked.
    #[derive(Clone, Default)]
    struct Disk(Arc<(AtomicU64, AtomicUsize)>);

    impl Disk {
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
                Some(disk.0.0.load(Ordering::SeqCst))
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
        let dir = tempfile::tempdir().unwrap();
        let disk = Disk::with(200 * GB);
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
        let dir = tempfile::tempdir().unwrap();
        let disk = Disk::with(60_000_000);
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
        let disk = Disk::with(60_000_000);
        let guard = disk.guard();
        let mut started = Vec::new();
        for count in [8, 20] {
            let dir = tempfile::tempdir().unwrap();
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
        disk.leave(20_000_000);
        until("one is stopped", || started[1].2.filled().is_some()).await;
        disk.looked_at().await;
        disk.looked_at().await;
        assert_eq!(started[0].2.filled(), None);
        assert!(group_alive(started[0].1));
    }

    /// A program that left the command's session is counted and stopped with it,
    /// also when what started it is gone.
    #[tokio::test]
    async fn a_program_in_a_session_of_its_own_is_stopped_too() {
        let dir = tempfile::tempdir().unwrap();
        let disk = Disk::with(60_000_000);
        // The program with a session of its own writes its id, then the file.
        let away = "use POSIX; POSIX::setsid(); open(P, \">pid\"); print P $$; close P; \
                    select(undef, undef, undef, 0.05) until -e \"go\"; \
                    open(B, \">big\"); for (1..20) { syswrite(B, \"x\" x 1000000) } sleep 600";
        let script = format!(
            "sh -c 'perl -e '\"'\"'{away}'\"'\"' & while [ ! -e left ]; do sleep 0.05; done'; \
             sleep 600"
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
        disk.leave(59_000_000);
        disk.looked_at().await;
        std::fs::write(dir.path().join("left"), "").unwrap();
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

    /// What each of these programs wrote is known only until it ends on macOS.
    #[tokio::test]
    async fn a_loop_of_short_programs_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big");
        let script = "printf '%0100000d' 0 > a; i=0; \
                      while [ $i -lt 5000 ]; do cat a >> big; i=$((i+1)); done; sleep 600";
        let (_child, pid) = start(script, dir.path());
        let grown = big.clone();
        let guard = DiskGuard::new(move |_| {
            let taken = std::fs::metadata(&grown).map_or(0, |about| about.len());
            Some(60_000_000_u64.saturating_sub(taken))
        });
        let watch = guard.watch(pid, [dir.path().into()]);
        until("it is stopped", || watch.filled().is_some()).await;
        until("it is gone", || !group_alive(pid)).await;
    }

    /// A folder whose drive doesn't answer doesn't keep the others from being
    /// looked at, nor a command from being started.
    #[tokio::test]
    async fn a_drive_that_does_not_answer_holds_up_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let disk = Disk::with(200 * GB);
        let (answer, answers) = std::sync::mpsc::channel::<()>();
        let (answers, asked) = (Mutex::new(answers), disk.clone());
        let guard = DiskGuard::new(move |folder| {
            if folder == Path::new("/dead") {
                let _ = lock(&answers).recv();
                return None;
            }
            asked.0.1.fetch_add(1, Ordering::SeqCst);
            Some(asked.0.0.load(Ordering::SeqCst))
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
        let dir = tempfile::tempdir().unwrap();
        let guard = Disk::with(200 * GB).guard();
        let (_child, pid) = start("sleep 600", dir.path());
        let watch = guard.watch(pid, ["/a".into(), "/b".into()]);
        assert_eq!(lock(&guard.0.folders).len(), 2);
        drop(watch);
        until("its threads end", || lock(&guard.0.folders).is_empty()).await;
    }

    #[test]
    fn the_real_disk_says_what_is_free() {
        let dir = tempfile::tempdir().unwrap();
        assert!(free_space(dir.path()).is_some_and(|free| free > 0));
        assert_eq!(free_space(&dir.path().join("missing")), None);
    }
}
