//! What a run without a terminal UI prints, when whoever reads it may stop.
//!
//! `koda exec … | head` closes the pipe in the middle of a run. `println!`
//! panics on that, which left the turn's commands running and a crash in the
//! log. The macros here take its place: the first write that fails is kept
//! ([`lost`]), later ones go nowhere, and the run stops as a signal would stop
//! it. A reader that leaves with everything it was sent ([`left`]) has lost
//! nothing: `koda exec … | grep -q yes` is a run that worked.

use std::io::Write as _;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Why stdout can't be written to any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lost {
    /// Nobody reads it, which is no failure: `head` has what it wants.
    Closed,
    /// The write failed, as on a full disk.
    Failed,
}

static LOST: OnceLock<Lost> = OnceLock::new();

/// Whether something written to stdout is lost, and why.
pub(crate) fn lost() -> Option<Lost> {
    LOST.get().copied()
}

/// Whether nobody reads stdout any more, and more of it would be lost.
pub(crate) fn left() -> Option<Lost> {
    lost().or_else(|| LEFT.load(Ordering::SeqCst).then_some(Lost::Closed))
}

static LEFT: AtomicBool = AtomicBool::new(false);

/// Tells [`gone`] that the reader left.
static GONE: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Watch for the reader of stdout to leave, if it is a pipe: a command that
/// runs for an hour writes nothing that would show it.
pub(crate) fn watch() {
    if !is_pipe(1) {
        return;
    }
    // It ends with the reader, or with Koda.
    std::thread::spawn(|| {
        let mut stdout = libc::pollfd {
            fd: 1,
            // macOS says nothing unless it is asked for something.
            events: libc::POLLHUP,
            revents: 0,
        };
        loop {
            // SAFETY: one valid `pollfd`, which outlives the call.
            let ready = unsafe { libc::poll(&mut stdout, 1, -1) };
            if ready > 0 {
                LEFT.store(true, Ordering::SeqCst);
                GONE.notify_one();
                return;
            }
            let interrupted =
                std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted;
            if ready < 0 && !interrupted {
                return;
            }
        }
    });
}

/// Returns once the reader [`watch`] looks out for has left.
pub(crate) async fn gone() {
    GONE.notified().await;
}

fn is_pipe(fd: i32) -> bool {
    stat(fd).is_some_and(|stat| stat.st_mode & libc::S_IFMT == libc::S_IFIFO)
}

/// Write to stdout, at once.
pub(crate) fn out(text: std::fmt::Arguments) {
    if lost().is_some() {
        return;
    }
    let mut stdout = std::io::stdout().lock();
    match stdout.write_fmt(text).and_then(|()| stdout.flush()) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {
            let _ = LOST.set(Lost::Closed);
        }
        Err(e) => {
            let _ = LOST.set(Lost::Failed);
            err(format_args!("Error: couldn't write to stdout: {e}\n"));
        }
    }
}

/// Write to stderr. With `2>&1 | head` it goes where stdout does, so a reader
/// that is gone is gone for both; alone, the run goes on without it.
pub(crate) fn err(text: std::fmt::Arguments) {
    if let Err(e) = std::io::stderr().lock().write_fmt(text)
        && e.kind() == std::io::ErrorKind::BrokenPipe
        && one_file(1, 2)
    {
        let _ = LOST.set(Lost::Closed);
    }
}

/// Whether two descriptors are the same open pipe or file.
fn one_file(a: i32, b: i32) -> bool {
    let id = |fd| stat(fd).map(|stat| (stat.st_dev, stat.st_ino));
    id(a).is_some() && id(a) == id(b)
}

fn stat(fd: i32) -> Option<libc::stat> {
    // SAFETY: an all-zero `stat` is a valid value of the plain C struct, and the
    // call only fills it in.
    unsafe {
        let mut stat: libc::stat = std::mem::zeroed();
        (libc::fstat(fd, &mut stat) == 0).then_some(stat)
    }
}

macro_rules! print {
    ($($arg:tt)*) => { $crate::pipes::out(format_args!($($arg)*)) };
}
macro_rules! println {
    () => { $crate::pipes::out(format_args!("\n")) };
    ($($arg:tt)*) => { $crate::pipes::out(format_args!("{}\n", format_args!($($arg)*))) };
}
macro_rules! eprint {
    ($($arg:tt)*) => { $crate::pipes::err(format_args!($($arg)*)) };
}
macro_rules! eprintln {
    () => { $crate::pipes::err(format_args!("\n")) };
    ($($arg:tt)*) => { $crate::pipes::err(format_args!("{}\n", format_args!($($arg)*))) };
}
pub(crate) use {eprint, eprintln, print, println};
