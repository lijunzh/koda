//! Stopping a command together with everything it started.
//!
//! Killing the child a caller spawned isn't enough. Under `bwrap` that child
//! is bwrap, whose own fork goes on running the command, and a shell's forked
//! jobs outlive the shell on every platform. A process group reaches them all.
//!
//! ## A session of its own
//!
//! The command leads a session too, as in Codex (`detach_from_tty`), so it
//! doesn't have the terminal Koda was started from. A program that asks for
//! something on the terminal itself (`/dev/tty`) is told there is none; one
//! that needs a terminal gets its own ([`crate::pty`]).
//!
//! Codex passes bwrap `--new-session` as well. Koda can't: bwrap's process 1
//! would leave the group, and with it whatever a command left running, which
//! Koda then would neither see nor stop. Codex has bwrap end that with the
//! command (`--die-with-parent`).
//!
//! ## What a group of its own costs
//!
//! Signals sent to Koda's group no longer reach the command, so a terminal's
//! Ctrl+C or hangup doesn't either. Whoever holds the [`ProcessGroup`] has to
//! stop it. Give the command a stdin that isn't Koda's terminal.
//!
//! A command that leaves the group on purpose (`setsid`, `set -m`) isn't
//! reached, except in a terminal, where [`kill_session`] kills every group in
//! the command's session. Only `setsid` leaves that. Under bwrap nothing gets
//! away: its process 1 is in the group, and the kernel ends the whole PID
//! namespace with it.
//!
//! ## A group outlives its leader
//!
//! A shell that runs `server &` and exits leaves the server in its group. As
//! in Codex, whose exec sessions own their process group, Koda treats the
//! group as the command's while anything in it is alive ([`group_alive`]),
//! and any process in it as the command's ([`group_of`]).

use tokio::process::{Child, Command};

/// Start `cmd` as the leader of a new session, and so of a new process group,
/// with none of Koda's open files but its stdin, stdout and stderr
/// ([`crate::descriptors`]). A command that can't get one isn't started.
#[cfg(unix)]
pub fn isolate(cmd: &mut Command) {
    // SAFETY: setsid is async-signal-safe, and the closure allocates nothing.
    unsafe {
        cmd.pre_exec(|| {
            // Fails only for the leader of a group, which a process just
            // forked isn't.
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    crate::descriptors::stdio_only(cmd);
}

/// Windows shim, as in [`crate::rlimits`]: there are no process groups to use,
/// and the sandbox treats Windows as out of scope.
#[cfg(not(unix))]
pub fn isolate(_cmd: &mut Command) {}

/// The group of a child started under [`isolate`]. Dropping this kills it, so
/// a call that's cut off takes its command with it.
///
/// Hold it in a binding declared after the [`Child`]. The child then outlives
/// it, and the group's id can't be reused before the kill.
#[derive(Debug)]
pub struct ProcessGroup {
    leader: Option<u32>,
}

impl ProcessGroup {
    /// The group `child` leads.
    pub fn of(child: &Child) -> Self {
        Self { leader: child.id() }
    }

    /// Kill every process in the group. Only the first call does anything.
    /// A group that wouldn't die is logged by [`kill_group`].
    pub fn kill(&mut self) {
        if let Some(leader) = self.leader.take() {
            kill_group(leader);
        }
    }

    /// The command finished. Whatever it left running stays running, and the
    /// id is no longer ours to signal.
    pub fn release(&mut self) {
        self.leader = None;
    }

    /// The leader's id, while the group is ours. A caller that hands the group
    /// to someone else (a registry of background commands) does that first
    /// and then [`Self::release`]s it, so it is never nobody's.
    pub fn leader(&self) -> Option<u32> {
        self.leader
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Send SIGINT to the group `leader` leads, as Ctrl+C would: Codex's
/// `interrupt_process_group`, which its `write_stdin` uses for Ctrl+C to a
/// command with no terminal. Harmless when the group is gone.
#[cfg(unix)]
pub fn interrupt_group(leader: u32) -> bool {
    // SAFETY: `killpg` takes plain integers and touches no memory.
    unsafe { libc::killpg(leader as libc::pid_t, libc::SIGINT) == 0 }
}

#[cfg(not(unix))]
pub fn interrupt_group(_leader: u32) -> bool {
    false
}

/// The number of a signal by its name (`TERM`, `SIGTERM`, `term`) or number,
/// with its name, as `kill` takes them. Only those a command may reasonably
/// be sent; a name `kill` knows and this doesn't is `None`.
#[cfg(unix)]
pub fn signal_named(signal: &str) -> Option<(i32, &'static str)> {
    const SIGNALS: [(&str, i32); 14] = [
        ("SIGHUP", libc::SIGHUP),
        ("SIGINT", libc::SIGINT),
        ("SIGQUIT", libc::SIGQUIT),
        ("SIGABRT", libc::SIGABRT),
        ("SIGKILL", libc::SIGKILL),
        ("SIGUSR1", libc::SIGUSR1),
        ("SIGUSR2", libc::SIGUSR2),
        ("SIGALRM", libc::SIGALRM),
        ("SIGTERM", libc::SIGTERM),
        ("SIGSTOP", libc::SIGSTOP),
        ("SIGTSTP", libc::SIGTSTP),
        ("SIGCONT", libc::SIGCONT),
        ("SIGWINCH", libc::SIGWINCH),
        ("SIGPIPE", libc::SIGPIPE),
    ];
    let upper = signal.to_ascii_uppercase();
    let number = upper.parse::<i32>().ok();
    SIGNALS
        .into_iter()
        .find(|(name, n)| {
            number.map_or_else(
                || *name == upper || name.strip_prefix("SIG") == Some(upper.as_str()),
                |number| *n == number,
            )
        })
        .map(|(name, n)| (n, name))
}

#[cfg(not(unix))]
pub fn signal_named(_signal: &str) -> Option<(i32, &'static str)> {
    None
}

/// Send `signal` once to every process of the command whose group `leader`
/// led, or to its whole session for one in a terminal (`in_terminal`; see
/// [`kill_session`] for why that is more than the group).
///
/// On Linux the command's group also holds what Koda put around it: bwrap,
/// and stage 2's bridge to the proxy. They are left out. bwrap would end at a
/// `SIGUSR1` that the command waits for, and the command's exit code would be
/// lost with it; the bridge's end would cut the command off from the network.
///
/// Nor does a signal that ends a process by default, but isn't meant to end the
/// command (`ends` is false), go to one that would die of it, as long as another
/// waits for it: the
/// shell that started a server, whose end takes the bridge along, or the `tee`
/// that writes its log. Only Linux says what a process waits for; on macOS,
/// where no bridge depends on the shell, all of them get the signal.
///
/// Whether there was a process to send it to: there is none while bwrap is
/// still setting the sandbox up.
#[cfg(unix)]
pub fn signal_command(leader: u32, signal: i32, in_terminal: bool, ends: bool) -> bool {
    #[cfg(target_os = "linux")]
    if ends {
        return end_command(|| members(leader, in_terminal), signal);
    }
    #[cfg(target_os = "linux")]
    let pids = {
        let pids: Vec<libc::pid_t> = members(leader, in_terminal)
            .into_iter()
            .map(|p| p.pid)
            .collect();
        let harmless = [libc::SIGSTOP, libc::SIGTSTP, libc::SIGCONT, libc::SIGWINCH];
        let picks = !harmless.contains(&signal);
        let waiting: Vec<libc::pid_t> = pids
            .iter()
            .copied()
            .filter(|pid| picks && catches(*pid, signal))
            .collect();
        if waiting.is_empty() { pids } else { waiting }
    };
    #[cfg(not(target_os = "linux"))]
    let _ = ends;
    #[cfg(not(target_os = "linux"))]
    let pids: Vec<libc::pid_t> = if in_terminal {
        session_members(leader).into_iter().map(|m| m.0).collect()
    } else {
        // SAFETY: `killpg` takes plain integers and touches no memory. It
        // fails harmlessly when the group is already gone.
        return unsafe { libc::killpg(leader as libc::pid_t, signal) == 0 };
    };
    let mut sent = false;
    for pid in pids {
        // SAFETY: `kill` takes plain integers and touches no memory.
        sent |= unsafe { libc::kill(pid, signal) == 0 };
    }
    sent
}

/// The living processes of the command whose group `leader` led, or of its
/// whole session: not what Koda put around it.
#[cfg(target_os = "linux")]
fn members(leader: u32, in_terminal: bool) -> Vec<Process> {
    processes()
        .into_iter()
        .filter(|p| match in_terminal {
            true => p.session == leader,
            false => p.group == leader as libc::pid_t,
        })
        .filter(|p| !p.dead && !is_sandbox_s_own(p.pid))
        .collect()
}

/// How long the processes that `signal` ends at once may take, all told.
#[cfg(target_os = "linux")]
const DYING: std::time::Duration = std::time::Duration::from_millis(200);

/// Send `signal`, one that asks a command to stop, to all of `members`, and
/// to what they were forking just then: `sh -c "sleep 60"` stopped at the
/// wrong moment died and left the `sleep` it had just forked, for good.
///
/// A process that the signal ends at once forks nothing because of it, so what
/// such a one leaves is told as well. A process that catches the signal may
/// start programs to clean up, and they aren't to be stopped: what is new then
/// is left alone, unless its parent is known to be the other kind.
#[cfg(target_os = "linux")]
fn end_command(members: impl Fn() -> Vec<Process>, signal: i32) -> bool {
    let deadline = std::time::Instant::now() + DYING;
    // Each one told, and whether the signal ends it at once.
    let mut told: std::collections::HashMap<libc::pid_t, bool> = Default::default();
    let mut sent = false;
    loop {
        let new: Vec<libc::pid_t> = members()
            .into_iter()
            .filter(|p| !told.contains_key(&p.pid))
            .filter(|p| match told.get(&p.parent) {
                Some(ends_at_once) => *ends_at_once,
                None => told.values().all(|ends_at_once| *ends_at_once),
            })
            .map(|p| p.pid)
            .collect();
        if new.is_empty() {
            return sent;
        }
        for pid in new {
            // Before it has the signal, or it could be gone.
            told.insert(pid, !holds(pid, signal));
            // SAFETY: `kill` takes plain integers and touches no memory.
            sent |= unsafe { libc::kill(pid, signal) == 0 };
        }
        // Until they are gone they may still fork.
        let lives = |pid: libc::pid_t| Process::read(pid).is_some_and(|p| !p.dead);
        while told.iter().any(|(pid, ends)| *ends && lives(*pid))
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        // One that is still there waited for the signal in a way that doesn't
        // show, as `sigwait` does.
        for (pid, ends_at_once) in &mut told {
            *ends_at_once &= !lives(*pid);
        }
    }
}

/// Whether `pid` lives on after `signal`, for a while at least: it catches or
/// ignores it, or takes it up when it likes.
#[cfg(target_os = "linux")]
fn holds(pid: libc::pid_t, signal: i32) -> bool {
    let blocked = signals(pid, "SigBlk:");
    let has = |mask: u64, signal: i32| mask & (1 << (signal - 1)) != 0;
    has(signals(pid, "SigCgt:") | signals(pid, "SigIgn:"), signal)
        // libc blocks every signal for a moment while it starts a program,
        // which nobody does to wait for one.
        || (has(blocked, signal) && !has(blocked, libc::SIGSEGV))
}

#[cfg(not(unix))]
pub fn signal_command(_leader: u32, _signal: i32, _in_terminal: bool, _ends: bool) -> bool {
    false
}

/// Whether `pid` has a handler for `signal`.
#[cfg(target_os = "linux")]
fn catches(pid: libc::pid_t, signal: i32) -> bool {
    signals(pid, "SigCgt:") & (1 << (signal - 1)) != 0
}

/// One of the sets of signals in `/proc/<pid>/status`; empty for a process
/// that is gone.
#[cfg(target_os = "linux")]
fn signals(pid: libc::pid_t, set: &str) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap_or_default()
        .lines()
        .find_map(|line| line.strip_prefix(set))
        .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok())
        .unwrap_or_default()
}

/// Whether `pid` is bwrap or stage 2, not something the command started. The
/// bridge is a fork of stage 2 and keeps its arguments; the command itself
/// has replaced them.
#[cfg(target_os = "linux")]
fn is_sandbox_s_own(pid: libc::pid_t) -> bool {
    let Ok(args) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
        return false;
    };
    let mut args = args.split(|b| *b == 0);
    let program = args.next().unwrap_or_default();
    let name = program.rsplit(|b| *b == b'/').next().unwrap_or_default();
    name == b"bwrap"
        || name == b"koda-sandbox-stage2"
        || args.next() == Some(crate::stage2::STAGE2_ARG1.as_bytes())
}

/// Whether any process is left in the group `leader` led, the leader itself
/// included. On macOS a leader that has exited but not been reaped still
/// counts, so reap it first.
///
/// On Linux only a process that hasn't died counts. bwrap's process 1 is in
/// the group and outlives the bwrap Koda started by a moment, so whatever
/// adopts orphans has to reap it. In a container that is process 1, which
/// often reaps nothing, Koda itself when the container runs only Koda: the
/// signal reaches the zombie for good, and every command seemed to run on.
/// A group is dead only when two looks in a row find nothing alive in it: one
/// can miss a process whose parent forked it and died meanwhile, and a server
/// taken for dead would be left running.
#[cfg(unix)]
pub fn group_alive(leader: u32) -> bool {
    // SAFETY: signal 0 only checks that the group exists and may be signalled.
    let signalled = unsafe { libc::killpg(leader as libc::pid_t, 0) == 0 };
    #[cfg(target_os = "linux")]
    return signalled
        && !(only_dead_in(leader as libc::pid_t) && only_dead_in(leader as libc::pid_t));
    #[cfg(not(target_os = "linux"))]
    signalled
}

#[cfg(not(unix))]
pub fn group_alive(_leader: u32) -> bool {
    false
}

/// The process group `pid` is in, if it's alive.
#[cfg(unix)]
pub fn group_of(pid: u32) -> Option<u32> {
    // SAFETY: plain integer in and out; fails with -1 for a gone process.
    let pgid = unsafe { libc::getpgid(pid as libc::pid_t) };
    (pgid > 0).then_some(pgid as u32)
}

#[cfg(not(unix))]
pub fn group_of(_pid: u32) -> Option<u32> {
    None
}

/// Whether the process `pid` is alive.
#[cfg(unix)]
pub fn process_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

#[cfg(not(unix))]
pub fn process_alive(_pid: u32) -> bool {
    false
}

/// How long [`kill_group`] and [`kill_session`] go on killing processes that
/// are still running. Codex waits as long for a group it killed
/// (`wait_for_process_group_exit` in its `utils/pty`, a second where its MCP
/// launcher calls it). A killed process is gone as soon as the kernel runs it
/// again, so this only runs out on a machine too busy to.
#[cfg(unix)]
const KILL_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// SIGKILL every process in the group `leader` led, and say whether that
/// settled it: `true` when nothing in the group can run again, `false` when
/// something was still running after a second (logged, too). Harmless, and
/// `true`, when the group is already gone.
///
/// One kill isn't always enough. A process caught by it in the middle of a
/// fork can leave the new child alive in the group: Linux restarts such a
/// fork so the child gets the signal too, but macOS doesn't (`bash -c 'sleep
/// 71 & sleep 72; wait'` killed just as it started left a `sleep` behind 24
/// times in 400). So on macOS the group is killed again, a millisecond apart,
/// until nothing in it is running: whatever a dying process forked is in the
/// group by then, and has been killed. The processes still running hold the
/// group's id, so each kill reaches the group that was meant, whoever leads
/// it and whether or not the leader has been reaped.
///
/// It used to kill a second time once the leader had died, which it could
/// only see in a child of its own, and waited 100 ms for: a busy machine, or
/// a group led by someone else's child (one a finished command left its jobs
/// in), got one kill and could keep a job.
#[cfg(target_os = "macos")]
pub fn kill_group(leader: u32) -> bool {
    let deadline = std::time::Instant::now() + KILL_WAIT;
    // Nothing was seen running after the last kill.
    let mut quiet = false;
    loop {
        // SAFETY: `killpg` takes plain integers and touches no memory. It
        // fails harmlessly when the group is already gone.
        unsafe { libc::killpg(leader as libc::pid_t, libc::SIGKILL) };
        if may_be_running(leader) {
            quiet = false;
        } else if quiet {
            return true;
        } else {
            // Quiet once: kill and look once more. The list can miss a
            // child that a process forked as it died; the kill doesn't.
            quiet = true;
        }
        if std::time::Instant::now() >= deadline {
            tracing::warn!(
                "process group {leader} still has running processes {KILL_WAIT:?} after its kill"
            );
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// SIGKILL every process in the group `leader` led. Always `true`: Linux
/// delivers a group's kill to a process being forked too, so nothing in the
/// group can run again once `killpg` returns, though the processes may not
/// have died yet ([`group_alive`] says when the last one has). Koda runs on
/// nothing else but macOS, where one kill isn't enough.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn kill_group(leader: u32) -> bool {
    // SAFETY: `killpg` takes plain integers and touches no memory. It fails
    // harmlessly when the group is already gone.
    unsafe { libc::killpg(leader as libc::pid_t, libc::SIGKILL) };
    true
}

/// Whether a process of `group` may still be running after a kill, so that
/// it, or something it forks, may be one the kill missed.
///
/// macOS lists a group's dead-but-unreaped processes with its running ones,
/// and answers "no such process" for the details of a dead one and of one
/// that is exiting: taking that answer for "dead" let a job through on a
/// busy machine. So only two things count as not running: off the list, and
/// the leader when it is our own child and has died (it stays listed until
/// its `Child` is waited on).
#[cfg(target_os = "macos")]
fn may_be_running(group: u32) -> bool {
    let mut pids = [0 as libc::pid_t; 256];
    // SAFETY: `pids` is a writable buffer of the size given, in bytes.
    let listed = unsafe {
        libc::proc_listpgrppids(
            group as libc::pid_t,
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(&pids) as libc::c_int,
        )
    };
    let Ok(listed) = usize::try_from(listed) else {
        // Can't list them: go by whether the group can still be signalled.
        return group_alive(group);
    };
    pids.iter()
        .take(listed)
        .any(|pid| !(*pid == group as libc::pid_t && died_unreaped(group)))
}

/// Whether `leader` is a child of ours that has died and not been reaped.
/// `WNOWAIT` leaves it for whoever reaps it, such as a [`Child`] that waits
/// on it later.
#[cfg(target_os = "macos")]
fn died_unreaped(leader: u32) -> bool {
    // SAFETY: an all-zero `siginfo_t` is a valid value of the plain C struct.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is a valid, writable `siginfo_t`; the other arguments
    // are plain integers. `WNOWAIT` leaves the child unreaped.
    let found = unsafe {
        libc::waitid(
            libc::P_PID,
            leader as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOWAIT | libc::WNOHANG,
        )
    };
    // ECHILD: reaped already, or not our child. With WNOHANG, a child still
    // running leaves `info` as it was: zero.
    found == 0 && info.si_signo == libc::SIGCHLD
}

/// No process groups here (see [`isolate`]), so nothing is left in one.
#[cfg(not(unix))]
pub fn kill_group(_leader: u32) -> bool {
    true
}

/// SIGKILL every process in the session `leader` leads, every group in it,
/// and say whether that settled it, as [`kill_group`] does for one group:
/// `true` when nothing in the session runs any more, `false` (logged) when
/// something still did after a second. For a command in a terminal, which
/// leads that terminal's session ([`crate::pty::attach`]).
///
/// The leader's group isn't all a terminal's session holds. A shell with job
/// control, as every interactive one is, gives each job a group of its own,
/// and moves itself to one when it doesn't lead the session: under Linux's
/// `sh -c` (dash runs `bash -l` as its child) and bwrap, the Terminal's
/// shell is in a group of its own. [`kill_group`] killed only `sh`, and the
/// shell lived on as long as the kernel's hangup missed it: for good when a
/// command was running in the foreground, which the hangup reaches instead.
/// A background job (`server &`) outlived the Terminal on every platform.
///
/// Each pass lists the session's processes, kills each with its group (a
/// group never spans sessions, so that reaches nothing else), and looks
/// again, until two passes find nothing: a process forked as its parent was
/// killed is in the session by the next one.
#[cfg(unix)]
pub fn kill_session(leader: u32) -> bool {
    if leader == 0 {
        // Not a process: 0 would name our own session and group.
        return true;
    }
    let deadline = std::time::Instant::now() + KILL_WAIT;
    // Nothing was found running after the last kill.
    let mut quiet = false;
    loop {
        let members = session_members(leader);
        // SAFETY: `killpg` and `kill` take plain integers and touch no
        // memory. They fail harmlessly for a group or process already gone.
        unsafe {
            libc::killpg(leader as libc::pid_t, libc::SIGKILL);
            for &(pid, group) in &members {
                libc::killpg(group, libc::SIGKILL);
                libc::kill(pid, libc::SIGKILL);
            }
        }
        if !members.is_empty() {
            quiet = false;
        } else if quiet {
            return true;
        } else {
            quiet = true;
        }
        if std::time::Instant::now() >= deadline {
            tracing::warn!(
                "session {leader} still has running processes {KILL_WAIT:?} after its kill"
            );
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[cfg(not(unix))]
pub fn kill_session(_leader: u32) -> bool {
    true
}

/// Whether any process of the session `leader` led hasn't died, as
/// [`group_alive`] asks of a group: every group in it counts, and a process
/// that died and isn't reaped yet doesn't.
#[cfg(unix)]
pub fn session_alive(leader: u32) -> bool {
    leader != 0 && !session_members(leader).is_empty()
}

#[cfg(not(unix))]
pub fn session_alive(_leader: u32) -> bool {
    false
}

/// The processes of the session `leader` leads that haven't died, each with
/// its group.
#[cfg(target_os = "linux")]
fn session_members(leader: u32) -> Vec<(libc::pid_t, libc::pid_t)> {
    let all = processes().into_iter();
    all.filter(|p| p.session == leader && !p.dead)
        .map(|p| (p.pid, p.group))
        .collect()
}

/// Whether `/proc` shows processes in `group` and every one of them has died.
#[cfg(target_os = "linux")]
fn only_dead_in(group: libc::pid_t) -> bool {
    let all = processes().into_iter();
    let mut members = all.filter(|p| p.group == group).peekable();
    members.peek().is_some() && members.all(|p| p.dead)
}

/// A process as `/proc` shows it.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq)]
pub(crate) struct Process {
    pub(crate) pid: libc::pid_t,
    pub(crate) parent: libc::pid_t,
    group: libc::pid_t,
    pub(crate) session: u32,
    /// It died and isn't reaped yet.
    pub(crate) dead: bool,
}

#[cfg(target_os = "linux")]
impl Process {
    /// `None` when there is none of that number, not even a dead one.
    fn read(pid: libc::pid_t) -> Option<Self> {
        Self::parse(&std::fs::read(format!("/proc/{pid}/stat")).ok()?)
    }

    /// From the text of `/proc/<pid>/stat`:
    /// `pid (comm) state ppid pgrp session ... num_threads ...`.
    fn parse(stat: &[u8]) -> Option<Self> {
        // comm is any bytes, spaces and parentheses too: read what follows
        // its last `)`.
        let stat = String::from_utf8_lossy(stat);
        let (before, after) = stat.rsplit_once(')')?;
        let fields: Vec<&str> = after.split_whitespace().collect();
        let threads: u32 = fields.get(17)?.parse().ok()?;
        Some(Self {
            pid: before.split_whitespace().next()?.parse().ok()?,
            parent: fields.get(1)?.parse().ok()?,
            group: fields.get(2)?.parse().ok()?,
            session: fields.get(3)?.parse().ok()?,
            // A process whose main thread has ended is a `Z` too, and runs on
            // in its other threads.
            dead: matches!(fields[0], "Z" | "X") && threads <= 1,
        })
    }
}

/// Every process `/proc` lists; none when it can't be read. Not a snapshot:
/// a process forked while this reads can be missing.
#[cfg(target_os = "linux")]
pub(crate) fn processes() -> Vec<Process> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_name().as_encoded_bytes()[0].is_ascii_digit())
        .filter_map(|entry| Process::parse(&std::fs::read(entry.path().join("stat")).ok()?))
        .collect()
}

/// The ids of all processes, those of other users too.
#[cfg(target_os = "macos")]
pub(crate) fn all_pids() -> Vec<libc::pid_t> {
    // SAFETY: a null buffer of size 0 asks only for the number of processes.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let Ok(count) = usize::try_from(count) else {
        return Vec::new();
    };
    // Room for processes started since.
    let mut pids = vec![0 as libc::pid_t; count + 64];
    // SAFETY: `pids` is a writable buffer of the size given, in bytes.
    let listed = unsafe {
        libc::proc_listallpids(
            pids.as_mut_ptr().cast(),
            libc::c_int::try_from(std::mem::size_of_val(pids.as_slice())).unwrap_or(0),
        )
    };
    let listed = usize::try_from(listed).unwrap_or(0);
    pids.truncate(listed);
    pids.retain(|&pid| pid > 0);
    pids
}

/// The processes of the session `leader` leads that haven't died, each with
/// its group. macOS answers "no such process" for the session of one that
/// has died and isn't reaped yet, so the leader, dead and waiting for its
/// `Child` to be waited on, isn't listed.
#[cfg(target_os = "macos")]
fn session_members(leader: u32) -> Vec<(libc::pid_t, libc::pid_t)> {
    all_pids()
        .into_iter()
        // SAFETY: `getsid` and `getpgid` take a plain integer and fail
        // with -1 for a process that is gone.
        .filter(|&pid| unsafe { libc::getsid(pid) } == leader as libc::pid_t)
        .filter_map(|pid| {
            // SAFETY: as above.
            let group = unsafe { libc::getpgid(pid) };
            (group > 0).then_some((pid, group))
        })
        .collect()
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn session_members(_leader: u32) -> Vec<(libc::pid_t, libc::pid_t)> {
    Vec::new()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt as _;

    /// An isolated command leads its session, and the group it is stopped by.
    #[tokio::test]
    async fn an_isolated_command_leads_a_session_and_a_group() {
        let mut cmd = Command::new("sleep");
        cmd.arg("600").kill_on_drop(true);
        isolate(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let pid = child.id().unwrap();
        // SAFETY: `getsid` takes a plain integer.
        assert_eq!(unsafe { libc::getsid(pid as libc::pid_t) }, pid as i32);
        assert_eq!(group_of(pid), Some(pid));
        ProcessGroup::of(&child).kill();
        assert!(!child.wait().await.unwrap().success());
    }

    /// The PIDs of the processes whose command line matches `pattern`.
    fn running(pattern: &str) -> Vec<String> {
        let out = std::process::Command::new("pgrep")
            .args(["-f", pattern])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .map(str::to_owned)
            .collect()
    }

    /// Fail if a process matching `pattern` is still running, after killing it.
    fn assert_none_left(pattern: &str) {
        // A killed `sleep` is gone once the kernel has got to it, which a
        // busy runner can take a moment over: wait up to 10 s for the last
        // of them. One still there then was left behind.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut left = running(pattern);
        while !left.is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
            left = running(pattern);
        }
        for pid in &left {
            let _ = std::process::Command::new("kill")
                .args(["-9", pid])
                .status();
        }
        assert!(left.is_empty(), "{} left behind: {left:?}", left.len());
    }

    /// A group with nothing in it but a process that died and nobody reaped
    /// is gone, though a signal still finds it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_group_of_the_dead_is_not_alive() {
        let mut child = std::process::Command::new("sleep")
            .arg("600")
            .process_group(0)
            .spawn()
            .unwrap();
        let group = child.id();
        assert!(group_alive(group));
        child.kill().unwrap();
        // SAFETY: an all-zero `siginfo_t` is a valid value, and writable here.
        // `WNOWAIT` waits for the child's end and leaves it unreaped.
        let waited = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let how = libc::WEXITED | libc::WNOWAIT;
            libc::waitid(libc::P_PID, group, &mut info, how)
        };
        assert_eq!(waited, 0);
        // SAFETY: signal 0 only checks that the group exists.
        let found = unsafe { libc::killpg(group as libc::pid_t, 0) };
        assert_eq!(found, 0, "the zombie should still be there");
        assert!(!group_alive(group));
        child.wait().unwrap();
    }

    /// A shell that leaves a job and exits while the group is looked at: the
    /// look may miss the job and find only the dead shell. The group is alive
    /// all along. With one look instead of two, 70 rounds in 100 failed.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_group_is_alive_while_its_leader_leaves_a_job() {
        for round in 0..30 {
            let mut child = std::process::Command::new("sh")
                .args(["-c", "sleep 0.01; sleep 600 & exit"])
                .process_group(0)
                .spawn()
                .unwrap();
            let group = child.id();
            let end = std::time::Instant::now() + std::time::Duration::from_millis(30);
            let mut alive = true;
            while alive && std::time::Instant::now() < end {
                alive = group_alive(group);
            }
            kill_group(group);
            child.wait().unwrap();
            assert!(alive, "taken for dead in round {round}");
        }
    }

    /// What a command was forking as it was told to stop is told as well,
    /// unless it may be the command's own cleaning up.
    #[cfg(target_os = "linux")]
    #[test]
    fn what_a_stopped_command_was_just_forking_is_stopped() {
        for (script, stopped) in [
            ("sleep 300 & wait", true),
            // It cleans up, and is there until that is done, or isn't.
            ("trap 'wait' TERM; sleep 300 & wait", false),
            ("trap 'exit' TERM; sleep 300 & wait", false),
            // Paused, it lives on and nothing shows it, as in `sigwait`.
            ("sleep 300 & kill -STOP $$; wait", false),
        ] {
            let mut child = std::process::Command::new("sh")
                .args(["-c", script])
                .process_group(0)
                .spawn()
                .unwrap();
            let leader = child.id();
            let until = |what: &str, done: &dyn Fn() -> bool| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
                while !done() {
                    assert!(std::time::Instant::now() < deadline, "{script}: {what}");
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            };
            until("its job runs", &|| {
                members(leader, false).iter().any(|p| {
                    std::fs::read(format!("/proc/{}/cmdline", p.pid))
                        .unwrap_or_default()
                        .starts_with(b"sleep")
                })
            });
            until("it is ready", &|| {
                let stat = std::fs::read_to_string(format!("/proc/{leader}/stat")).unwrap();
                !script.contains("STOP") || stat.contains(") T ")
            });
            // As if the job hadn't been there yet on the first look.
            let looks = std::cell::Cell::new(0);
            let look = || {
                looks.set(looks.get() + 1);
                let mut found = members(leader, false);
                if looks.get() == 1 {
                    found.retain(|p| p.pid == leader as libc::pid_t);
                }
                found
            };
            assert!(end_command(look, libc::SIGTERM));
            let job = || {
                members(leader, false)
                    .iter()
                    .any(|p| p.pid != leader as libc::pid_t)
            };
            if stopped {
                until("its job is stopped", &|| !job());
            } else {
                assert!(looks.get() > 1 && job(), "{script}");
            }
            kill_group(leader);
            child.wait().unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_is_read_from_its_stat() {
        let rest = "1 7 7 0 -1 4194560 1 0 0 0 0 0 0 0 20 0";
        for (name, state, threads, dead) in [
            (&b"sleep"[..], "S", 1, false),
            (b"sleep", "Z", 1, true),
            // Its main thread ended, and another runs on.
            (b"server", "Z", 3, false),
            (b"a) Z 9 (b", "R", 1, false),
            (b"\xff\xfe", "S", 1, false),
        ] {
            let mut stat = b"42 (".to_vec();
            stat.extend_from_slice(name);
            stat.extend_from_slice(format!(") {state} {rest} {threads} 0 5\n").as_bytes());
            let read = Process {
                pid: 42,
                parent: 1,
                group: 7,
                session: 7,
                dead,
            };
            let text = String::from_utf8_lossy(&stat);
            assert_eq!(Process::parse(&stat), Some(read), "{text}");
        }
    }

    /// Killed while the shell is forking its jobs, the group leaves none
    /// behind. Before the second kill, macOS kept a `sleep` alive about one
    /// time in sixteen; Linux never does.
    #[test]
    fn a_group_killed_mid_fork_leaves_nothing() {
        // 81311 and 81312 s: no other test sleeps that long, so pgrep finds only these.
        for i in 0..200u64 {
            let mut child = std::process::Command::new("bash")
                .args(["-c", "sleep 81311 & sleep 81312; wait"])
                .process_group(0)
                .spawn()
                .unwrap();
            // From at once to 4 ms in: across the shell's two forks.
            std::thread::sleep(std::time::Duration::from_micros(i % 9 * 500));
            assert!(kill_group(child.id()), "the group was still running");
            child.wait().unwrap();
        }
        assert_none_left("^sleep 8131[12]$");
    }

    /// The same for a group whose leader isn't a child of ours, as the group
    /// a finished command left its jobs in no longer is. The kill once
    /// waited for the leader to die before killing again, which it can only
    /// see in a child of its own (and only for 100 ms), so such a group got
    /// one kill, and on macOS a job forked during it lived on.
    ///
    /// Bounded by time as well as count: 600 rounds took 39-45 s on macOS CI,
    /// near nextest's 60 s limit, and timed out there. The bug showed in
    /// about 6% of rounds, so the 100 rounds always run (four passes over
    /// the delays) still catch it almost surely; on a fast machine all 600
    /// run.
    #[test]
    fn a_group_led_by_another_s_child_killed_mid_fork_leaves_nothing() {
        use std::io::BufRead as _;
        const ROUNDS: u64 = 600;
        const AT_LEAST: u64 = 100;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let mut rounds = 0;
        // 81321 and 81322 s: no other test sleeps that long, so pgrep finds only these.
        for i in 0..ROUNDS {
            if i >= AT_LEAST && std::time::Instant::now() >= deadline {
                break;
            }
            rounds += 1;
            // `set -m` gives the job a group of its own, led by the inner
            // shell: the outer shell's child, not ours. `$!` is that group.
            let mut outer = std::process::Command::new("bash")
                .args([
                    "-c",
                    "set -m; bash -c 'sleep 81321 & sleep 81322; wait' & echo $!; wait",
                ])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let mut line = String::new();
            std::io::BufReader::new(outer.stdout.take().unwrap())
                .read_line(&mut line)
                .unwrap();
            let leader: u32 = line.trim().parse().expect("the job's process group");
            // From at once to 6 ms in: across the inner shell's start and
            // its two forks.
            std::thread::sleep(std::time::Duration::from_micros(i % 25 * 250));
            assert!(kill_group(leader), "the group was still running");
            outer.wait().unwrap();
        }
        eprintln!("{rounds} rounds");
        assert_none_left("^sleep 8132[12]$");
    }
}
