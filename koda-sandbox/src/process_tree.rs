//! All the processes of a command, and what they do, for
//! [`crate::disk_guard`].
//!
//! [`crate::process_group`] finds a command by its group or its session. A
//! program that starts another in a session of its own (Python's
//! `start_new_session`, Node's `detached`) gets out of both on macOS, and is
//! found here by its parent. Once found, it is known by its session, also when
//! the parent is gone. One whose parent was gone before anyone looked isn't
//! found. On Linux bubblewrap ends those with the command.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// What processes have done since they started.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Usage {
    /// Whether any is alive.
    pub(crate) alive: bool,
    /// Bytes written to files.
    pub(crate) written: u64,
    /// Processor time spent in the kernel, which is where files are written and
    /// programs are started. It has the time of children that have ended.
    pub(crate) kernel: Duration,
}

/// The processes of the command whose session `leader` leads.
pub(crate) struct ProcessTree {
    leader: u32,
    /// The sessions its processes are in: the command's, and those that its
    /// processes made. Nothing else is in one, since a process is in the session
    /// of the one that started it until it makes its own. In the order found, so
    /// a session comes after the one it was started from.
    sessions: Vec<u32>,
    /// What each process had written when last looked at.
    each: HashMap<i32, u64>,
    /// What those that are gone had written.
    gone: u64,
    /// When [`Self::usage`] last looked, and what it found.
    seen: Option<(Instant, Usage)>,
}

/// A living process.
struct Member {
    pid: i32,
    parent: i32,
    session: u32,
    /// When it started, where a process can have a parent that didn't start it:
    /// on macOS a debugger is the parent of what it is attached to.
    started: u64,
}

impl ProcessTree {
    pub(crate) fn new(leader: u32) -> Self {
        Self {
            leader,
            sessions: vec![leader],
            each: HashMap::new(),
            gone: 0,
            seen: None,
        }
    }

    /// The command's processes now.
    fn members(&mut self) -> Vec<Member> {
        if self.leader == 0 {
            // Not a process: 0 would name our own session.
            return Vec::new();
        }
        let mut others = all();
        let mut members: Vec<Member> = Vec::new();
        // When each one found started.
        let mut found = HashMap::new();
        // A child can be listed before its parent.
        loop {
            let (new, rest): (Vec<_>, Vec<_>) = others.into_iter().partition(|p: &Member| {
                self.sessions.contains(&p.session)
                    || found
                        .get(&p.parent)
                        .is_some_and(|parent| p.made_a_session(*parent))
            });
            others = rest;
            if new.is_empty() {
                break;
            }
            found.extend(new.iter().map(|p| (p.pid, p.started)));
            for member in &new {
                if !self.sessions.contains(&member.session) {
                    self.sessions.push(member.session);
                }
            }
            members.extend(new);
        }
        // The number of a session that has ended can be another's one day.
        let alive: HashSet<u32> = members.iter().map(|p| p.session).collect();
        self.sessions
            .retain(|session| *session == self.leader || alive.contains(session));
        members
    }

    /// What its processes have done. macOS forgets what one wrote when it
    /// ends, so that counts only if it was seen here before. What was seen less
    /// than `fresh` ago is good enough.
    pub(crate) fn usage(&mut self, fresh: Duration) -> Usage {
        if let Some((at, usage)) = self.seen
            && at.elapsed() < fresh
        {
            return usage;
        }
        let mut kernel = Duration::ZERO;
        let mut now = HashMap::new();
        let members = self.members();
        for member in &members {
            if let Some((written, busy)) = usage_of(member.pid) {
                kernel += busy;
                now.insert(member.pid, written);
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
        let usage = Usage {
            alive: !members.is_empty(),
            written,
            kernel,
        };
        self.seen = Some((Instant::now(), usage));
        usage
    }

    /// SIGKILL all of them, the command itself first: a program that starts its
    /// workers again when they end must be gone before they are. What a process
    /// starts while it is being killed is found by its session in the next round.
    pub(crate) fn kill(&mut self) {
        for _ in 0..3 {
            let found = !self.members().is_empty();
            for session in &self.sessions {
                crate::process_group::kill_session(*session);
            }
            if !found {
                return;
            }
        }
    }
}

impl Member {
    /// Whether it leads a session, made after the process that is its parent
    /// started, at `parent`. What is attached to a debugger is older, or in the
    /// session it was in: to follow that would lead to all of the user's apps.
    fn made_a_session(&self, parent: u64) -> bool {
        u32::try_from(self.pid) == Ok(self.session) && self.started >= parent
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
            started: 0,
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
            started: about.pbi_start_tvsec * 1_000_000 + about.pbi_start_tvusec,
        })
    };
    let pids = crate::process_group::all_pids();
    pids.into_iter().filter_map(member).collect()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn all() -> Vec<Member> {
    Vec::new()
}

/// The bytes `pid` has written to files, and its time in the kernel.
#[cfg(target_os = "macos")]
fn usage_of(pid: i32) -> Option<(u64, Duration)> {
    // SAFETY: a struct of integers, for which zeros are a value.
    let mut usage: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    // SAFETY: the struct that this flavor fills in.
    let told =
        unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut usage).cast()) } == 0;
    let ticks = usage.ri_system_time + usage.ri_child_system_time;
    told.then(|| {
        let busy = Duration::from_nanos(nanoseconds(ticks));
        // The first leaves out external drives. The second has what reached a
        // disk, which comes later.
        let written = usage.ri_logical_writes.max(usage.ri_diskio_byteswritten);
        (written, busy)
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

/// The bytes that `pid`, and those of its children that have ended, have written
/// to files, and their time in the kernel. What went to a file system in memory,
/// as `/tmp` can be, isn't in `write_bytes`. `wchar` has it, but also all that
/// went into pipes and sockets.
#[cfg(target_os = "linux")]
fn usage_of(pid: i32) -> Option<(u64, Duration)> {
    let io = std::fs::read_to_string(format!("/proc/{pid}/io")).ok()?;
    let written = io.lines().find_map(|l| l.strip_prefix("write_bytes:"))?;
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let stat = String::from_utf8_lossy(&stat);
    // What follows the name is `state ppid ... stime cutime cstime ...`.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let ticks = |at: usize| fields.get(at)?.parse::<u64>().ok();
    // SAFETY: a plain integer in and out.
    let a_second = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok()?;
    let busy = (ticks(12)? + ticks(14)?) * 1_000 / a_second.max(1);
    Some((written.trim().parse().ok()?, Duration::from_millis(busy)))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn usage_of(_pid: i32) -> Option<(u64, Duration)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A debugger is the parent of what it is attached to, which may lead to
    /// every app of the user.
    #[test]
    fn what_a_debugger_is_attached_to_is_not_the_command_s() {
        let parent = 100;
        for (session, started, followed) in [(7, 200, true), (7, 50, false), (1, 200, false)] {
            let process = Member {
                pid: 7,
                parent: 3,
                session,
                started,
            };
            let what = format!("session {session}, started at {started}");
            assert_eq!(process.made_a_session(parent), followed, "{what}");
        }
    }
}
