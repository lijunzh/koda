//! The signals that stop a run without a terminal UI: Ctrl+C, `kill`
//! (SIGTERM) and a closed terminal (SIGHUP).
//!
//! Koda's commands lead sessions of their own, so none of these reaches them:
//! a Koda that a signal simply ended would leave them running. `koda exec`
//! and `koda serve` therefore take the signals and stop their threads first.
//! The TUI has its own handler, which puts the terminal back as well.

use crate::pipes::Lost;
use tokio::signal::unix::{Signal, SignalKind, signal};

/// What asked the run to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    /// Ctrl+C (SIGINT).
    CtrlC,
    /// SIGTERM.
    Terminate,
    /// SIGHUP: the terminal is gone.
    Hangup,
    /// Not a signal: stdout can't be written to any more ([`crate::pipes`]).
    Output(Lost),
}

impl Stop {
    /// The code a process ended by this signal exits with, as a shell gives
    /// it.
    pub(crate) fn exit_code(self) -> i32 {
        match self {
            Self::CtrlC => 130,
            Self::Terminate => 143,
            Self::Hangup => 129,
            // As SIGPIPE would end it.
            Self::Output(Lost::Closed) => 141,
            Self::Output(Lost::Failed) => 1,
        }
    }
}

/// Whether Koda was started to ignore a closed terminal, as `nohup` does: it
/// then keeps ignoring it. Asked before anything listens for SIGHUP, which
/// replaces what the process was started with.
pub(crate) fn hangup_ignored() -> bool {
    // SAFETY: an all-zero `sigaction` is a valid value of the C struct, and
    // with a null new action the call only fills it in.
    unsafe {
        let mut now: libc::sigaction = std::mem::zeroed();
        libc::sigaction(libc::SIGHUP, std::ptr::null(), &mut now) == 0
            && now.sa_sigaction == libc::SIG_IGN
    }
}

/// Listens from the moment it is made, so a signal that comes before the
/// first [`Self::recv`] is kept instead of killing the process.
pub(crate) struct Signals {
    interrupt: Signal,
    terminate: Signal,
    /// `None` when the hangup is ignored.
    hangup: Option<Signal>,
}

impl Signals {
    pub(crate) fn listen() -> std::io::Result<Self> {
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
            hangup: match hangup_ignored() {
                true => None,
                false => Some(signal(SignalKind::hangup())?),
            },
        })
    }

    /// The next signal. One that arrives while nobody waits is kept.
    pub(crate) async fn recv(&mut self) -> Stop {
        let hangup = async {
            match &mut self.hangup {
                Some(hangup) => hangup.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = self.interrupt.recv() => Stop::CtrlC,
            _ = self.terminate.recv() => Stop::Terminate,
            _ = hangup => Stop::Hangup,
        }
    }
}

/// Which of stdin, stdout and stderr are the terminal, noted while it is
/// there: once it is gone, the system no longer says so.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Terminal([bool; 3]);

impl Terminal {
    pub(crate) fn now() -> Self {
        use std::io::IsTerminal;
        Self([
            std::io::stdin().is_terminal(),
            std::io::stdout().is_terminal(),
            std::io::stderr().is_terminal(),
        ])
    }

    /// The terminal is gone: point what went to it at `/dev/null`. Writing
    /// to it fails from here on, and `println!` panics on that, in the
    /// middle of stopping the run. A file or a pipe still gets its output.
    pub(crate) fn let_go(self) {
        use std::os::fd::AsRawFd;
        let Ok(null) = std::fs::File::options()
            .read(true)
            .write(true)
            .open("/dev/null")
        else {
            return;
        };
        for (fd, was_terminal) in (0..).zip(self.0) {
            if was_terminal {
                // SAFETY: both descriptors are open, and `dup2` leaves
                // `null` as it is.
                unsafe { libc::dup2(null.as_raw_fd(), fd) };
            }
        }
    }
}
