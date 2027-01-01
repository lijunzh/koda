//! All the processes of a command, and what they do, for
//! [`crate::disk_guard`].
//!
//! [`crate::process_group`] finds a command by its group or its session. A
//! program that starts another in a session of its own (Python's
//! `start_new_session`, Node's `detached`) gets out of both on macOS, and is
//! found here by its parent. Once found, it is known by its session, also when
//! the parent is gone. One whose parent was gone before the first look isn't
//! found.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// What processes have done since they started.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Usage {
    /// Bytes written to files.
    pub(crate) written: u64,
    /// Processor time spent in the kernel, which is where files are written and
    /// programs are started. It has the time of children that have ended.
    pub(crate) kernel: Duration,
}

/// The processes of the command whose session `leader` leads.
pub(crate) struct ProcessTree {
    leader: u32,
    /// The sessions its processes are in. Nothing else is in one: a process is
    /// in the session of the one that started it, or in one it made.
    sessions: HashSet<u32>,
    /// What each process had written when last looked at.
    each: HashMap<i32, u64>,
    /// What those that are gone had written.
    gone: u64,
}

/// A living process.
struct Member {
    pid: i32,
    parent: i32,
    session: u32,
}

impl ProcessTree {
    pub(crate) fn new(leader: u32) -> Self {
        Self {
            leader,
            sessions: HashSet::new(),
            each: HashMap::new(),
            gone: 0,
        }
    }

    /// The command's processes now.
    fn members(&mut self) -> Vec<Member> {
        if self.leader == 0 {
            // Not a process: 0 would name our own session.
            return Vec::new();
        }
        self.sessions.insert(self.leader);
        let mut others = all();
        let mut members: Vec<Member> = Vec::new();
        let mut pids = HashSet::new();
        // A child can be listed before its parent.
        loop {
            let (found, rest): (Vec<_>, Vec<_>) = others.into_iter().partition(|p: &Member| {
                self.sessions.contains(&p.session) || pids.contains(&p.parent)
            });
            others = rest;
            if found.is_empty() {
                break;
            }
            pids.extend(found.iter().map(|p| p.pid));
            self.sessions.extend(found.iter().map(|p| p.session));
            members.extend(found);
        }
        // The number of a session that has ended can be another's one day.
        self.sessions = members.iter().map(|p| p.session).collect();
        members
    }

    /// What its processes have done. macOS forgets what one wrote when it
    /// ends, so that counts only if it was seen here before.
    pub(crate) fn usage(&mut self) -> Usage {
        let mut kernel = Duration::ZERO;
        let mut now = HashMap::new();
        for member in self.members() {
            if let Some(usage) = usage_of(member.pid) {
                kernel += usage.kernel;
                now.insert(member.pid, usage.written);
            }
        }
        // Linux adds what a process wrote to its parent's count when it ends.
        if cfg!(target_os = "macos") {
            self.gone += self
                .each
                .iter()
                .filter(|(pid, written)| now.get(pid).is_none_or(|now| now < written))
                .map(|(_, written)| written)
                .sum::<u64>();
        }
        let written = self.gone + now.values().sum::<u64>();
        self.each = now;
        Usage { written, kernel }
    }

    /// SIGKILL all of them. What a process starts while it is being killed is
    /// found by its session in the next round.
    pub(crate) fn kill(&mut self) {
        for _ in 0..3 {
            let found = !self.members().is_empty();
            for session in self.sessions.iter().chain([&self.leader]) {
                crate::process_group::kill_session(*session);
            }
            if !found {
                return;
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn all() -> Vec<Member> {
    crate::process_group::processes()
        .into_iter()
        .filter(|p| !p.dead)
        .map(|p| Member {
            pid: p.pid,
            parent: p.parent,
            session: p.session,
        })
        .collect()
}

/// The user's own processes: macOS tells nothing of others'.
#[cfg(target_os = "macos")]
fn all() -> Vec<Member> {
    let member = |pid: libc::pid_t| {
        // SAFETY: a struct of integers and characters, for which zeros are a value.
        let mut about: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = libc::c_int::try_from(std::mem::size_of_val(&about)).ok()?;
        // SAFETY: a struct to fill in, of the size given.
        let filled = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&raw mut about).cast(),
                size,
            )
        };
        // SAFETY: `getsid` takes a plain integer, and fails with -1 for a
        // process that is gone.
        let session = unsafe { libc::getsid(pid) };
        (filled == size).then_some(Member {
            pid,
            parent: i32::try_from(about.pbi_ppid).ok()?,
            session: u32::try_from(session).ok()?,
        })
    };
    let pids = crate::process_group::all_pids();
    pids.into_iter().filter_map(member).collect()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn all() -> Vec<Member> {
    Vec::new()
}

/// What `pid` has done. Bytes count when it writes them, not when they reach
/// the disk.
#[cfg(target_os = "macos")]
fn usage_of(pid: i32) -> Option<Usage> {
    // SAFETY: a struct of integers, for which zeros are a value.
    let mut usage: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    // SAFETY: the struct that this flavor fills in.
    let told =
        unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut usage).cast()) } == 0;
    let ticks = usage.ri_system_time + usage.ri_child_system_time;
    told.then(|| Usage {
        written: usage.ri_logical_writes,
        kernel: Duration::from_nanos(nanoseconds(ticks)),
    })
}

/// The kernel counts time in ticks, 24 million a second on Apple Silicon.
#[cfg(target_os = "macos")]
fn nanoseconds(ticks: u64) -> u64 {
    #[repr(C)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }
    unsafe extern "C" {
        fn mach_timebase_info(info: *mut Timebase) -> libc::c_int;
    }
    static TIMEBASE: std::sync::LazyLock<(u128, u128)> = std::sync::LazyLock::new(|| {
        let mut info = Timebase { numer: 1, denom: 1 };
        // SAFETY: `info` has the layout of `mach_timebase_info_data_t`.
        unsafe { mach_timebase_info(&raw mut info) };
        (info.numer.into(), info.denom.max(1).into())
    });
    let (numer, denom) = *TIMEBASE;
    u64::try_from(u128::from(ticks) * numer / denom).unwrap_or(u64::MAX)
}

/// What `pid`, and those of its children that have ended, have done.
/// `write_bytes` leaves out a file system in memory, as `/tmp` often is, so
/// `wchar` counts when it is more, though that has what went into pipes too.
#[cfg(target_os = "linux")]
fn usage_of(pid: i32) -> Option<Usage> {
    let io = std::fs::read_to_string(format!("/proc/{pid}/io")).ok()?;
    let count = |name: &str| {
        let value = io.lines().find_map(|line| line.strip_prefix(name))?;
        value.trim().parse::<u64>().ok()
    };
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let stat = String::from_utf8_lossy(&stat);
    // What follows the name is `state ppid ... stime cutime cstime ...`.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let ticks = |at: usize| fields.get(at)?.parse::<u64>().ok();
    // SAFETY: a plain integer in and out.
    let a_second = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok()?;
    Some(Usage {
        written: count("wchar:").max(count("write_bytes:"))?,
        kernel: Duration::from_millis((ticks(12)? + ticks(14)?) * 1_000 / a_second.max(1)),
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn usage_of(_pid: i32) -> Option<Usage> {
    None
}
