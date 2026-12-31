//! `koda serve`: Koda's shared server on a Unix socket, which several
//! clients use at once, as `codex app-server --listen unix://` serves them.
//!
//! One host serves every connection. Each connection speaks what
//! `koda serve --stdio` speaks, one JSON-RPC message per line each way
//! ([`crate::stdio`]); Codex frames its socket as WebSocket, but Koda's
//! clients are local programs, and one framing for both transports keeps a
//! client's code the same for either.
//!
//! - **Routing, as Codex's:** a connection is subscribed to the threads it
//!   starts or forks. A thread's notifications and requests go to its
//!   subscribers; one with no thread, to every connection. What a new
//!   thread sends before its connection has the answer is held for it.
//! - **A thread outlives its client:** a connection that ends, or sends
//!   `thread/unsubscribe`, leaves the thread open, and a running turn goes
//!   on, and so do its background agents and commands. Once a thread has
//!   had no subscriber and nothing going on (no running turn, no request
//!   waiting, no background agent or command running) for a minute
//!   (`thread_unload_delay_secs`, Codex's `thread_unload_delay_secs`), Koda
//!   closes it.
//! - **Answers:** each request is answered on the connection that sent it;
//!   a client's answer to a server request (an approval, a question) is taken
//!   from any connection, and the first wins.
//! - **One server per folder, private to the user, as Codex's:** the socket
//!   lives in a folder only its owner may change, is readable by its owner
//!   only, and a lock keeps a second `koda serve` from taking it over. A
//!   connection from another user is refused.
//! - **A client that stops reading is let go, as Codex's is:** once
//!   4,096 messages wait for it (a TUI suspended with
//!   `Ctrl+Z`, a client that hangs), the server drops what waited and closes
//!   the connection, so one stuck client can't grow the server without end.
//!   Its threads go on; reattaching reads them again and resends their
//!   unanswered requests. Messages over 64 MiB end a connection too
//!   ([`crate::stdio`]).
//! - **`initialize`:** Koda's host is initialized once, when the server
//!   starts; each connection still sends `initialize` first and gets the same
//!   answer, followed by the config file's warnings.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::ops::ControlFlow;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use koda_core::config::KodaConfig;
use koda_protocol::dictation::{
    DictationAppendAudioParams, DictationCancelParams, DictationEmptyResponse,
    DictationFinishParams,
};
use koda_protocol::rpc::{self, ErrorObject, ErrorResponse, Message, RequestId, codes};
use koda_protocol::thread::{ThreadUnsubscribeParams, ThreadUnsubscribeStatus};
use koda_protocol::{Method, methods};
use serde_json::Value;
use tokio::io::BufReader;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::oneshot;

use crate::host::HostCommand;
use crate::in_process::{HostStart, RequestError, RequestHandle, launch, stop_host};
use crate::stdio::{
    Outbox, Read, ServeArgs, error_line, parse, read_message, too_long_line, write_lines,
};

/// The socket's file name, in [`default_socket_path`]'s folder.
const SOCKET_FILE: &str = "koda.sock";
/// The lock that keeps one server per folder.
const LOCK_FILE: &str = "koda-serve.lock";
/// How long a thread with no subscriber and no running turn stays open
/// unless `thread_unload_delay_secs` says otherwise, as Codex's
/// `thread_unload_delay_secs` defaults to.
const UNLOAD_DELAY: Duration = Duration::from_secs(60);
/// The unload delay `thread_unload_delay_secs` asks for: [`UNLOAD_DELAY`]
/// when unset. One too large to add to the clock is refused, and the server
/// doesn't start, as Codex refuses the config
/// (`thread_unload_delay_secs is too large`).
fn unload_delay(secs: Option<u64>) -> Result<Duration, ServeError> {
    let Some(secs) = secs else {
        return Ok(UNLOAD_DELAY);
    };
    let delay = Duration::from_secs(secs);
    if tokio::time::Instant::now().checked_add(delay).is_none() {
        return Err(ServeError::Config(format!(
            "thread_unload_delay_secs = {secs} is too large"
        )));
    }
    Ok(delay)
}

/// How long the server waits after failing to accept a connection.
const ACCEPT_RETRY: Duration = Duration::from_secs(1);

/// How long a starting server keeps its clients waiting for the threads it
/// opens by itself ([`Router::reopen_interrupted`]).
const REOPEN_WAIT: Duration = Duration::from_secs(10);
/// How long a request waits for a client unless `approval_wait_timeout_secs`
/// says otherwise: a day, so an approval asked overnight is still there in
/// the morning.
const APPROVAL_WAIT: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a server making way for a newer Koda waits for its threads'
/// background agents and commands unless `shutdown_grace_secs` says
/// otherwise: Codex's managed daemon's `shutdownGraceSeconds` default.
/// Running turns are waited for as long as they take, as the user chose;
/// background work can run for hours, and the agents cut off when this runs
/// out go on in the new server.
const UPDATE_GRACE: Duration = Duration::from_secs(60);
/// The most `shutdown_grace_secs` may ask for: Codex's five minutes
/// (`MAX_SHUTDOWN_GRACE_SECONDS`), so an update is never held back for
/// long by work that goes on in the new server anyway.
const MAX_UPDATE_GRACE_SECS: u64 = 5 * 60;
/// The update grace `shutdown_grace_secs` asks for: [`UPDATE_GRACE`] when
/// unset. One over [`MAX_UPDATE_GRACE_SECS`] is refused, and the server
/// doesn't start, as Codex's daemon refuses its settings
/// (`shutdown grace must be between 0 and 300 seconds`). Zero lets
/// background work hold nothing, as Codex's zero forces the shutdown right
/// after asking for a graceful one.
fn update_grace(secs: Option<u64>) -> Result<Duration, ServeError> {
    let Some(secs) = secs else {
        return Ok(UPDATE_GRACE);
    };
    if secs > MAX_UPDATE_GRACE_SECS {
        return Err(ServeError::Config(format!(
            "shutdown_grace_secs = {secs} is out of range: it must be between 0 and \
             {MAX_UPDATE_GRACE_SECS} seconds"
        )));
    }
    Ok(Duration::from_secs(secs))
}
/// How often a server making way asks the host whether background work
/// still runs: the host is the one that knows, as it is for the unload
/// delay, and an agent's finish has no message of its own to wait for.
const BACKGROUND_POLL: Duration = Duration::from_millis(250);
/// How many messages a new thread may send before its connection has the
/// answer that subscribes it; more are dropped, with a warning.
const HELD_LIMIT: usize = 1_000;
/// How long the server goes on reading a client it has refused for a message
/// over the limit, for the client to close its end.
const DISCARD_WAIT: Duration = Duration::from_secs(30);
/// How much of what such a client still sends is read and dropped: as much
/// again as the limit.
const DISCARD_BYTES: u64 = crate::stdio::MAX_MESSAGE_BYTES as u64;
/// How many messages may wait for one client before the server lets it go.
/// Codex lets a socket client go at 128; Koda waits longer because a
/// thread's first messages, up to [`HELD_LIMIT`], reach its client at once
/// when it subscribes, and a reattaching client is resent what waits for it.
pub(crate) const SLOW_CLIENT_LIMIT: usize = 4_096;

/// Where `koda serve` listens unless told otherwise: `serve/koda.sock` in
/// Koda's folder (`~/.config/koda`).
pub fn default_socket_path(home: &Path) -> PathBuf {
    home.join("serve").join(SOCKET_FILE)
}

/// Why the server couldn't start.
#[derive(Debug)]
pub enum ServeError {
    /// Koda's host didn't start.
    Start(RequestError),
    /// Another `koda serve` holds the socket.
    InUse(PathBuf),
    /// A setting in the config file can't be used.
    Config(String),
    /// The socket or its folder couldn't be made safely.
    Socket {
        /// The socket.
        path: PathBuf,
        /// What went wrong.
        error: std::io::Error,
    },
}

impl std::fmt::Display for ServeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Start(error) => error.fmt(f),
            Self::Config(message) => f.write_str(message),
            Self::InUse(path) => write!(
                f,
                "another koda serve is already listening at {}",
                path.display()
            ),
            Self::Socket { path, error } => {
                write!(f, "couldn't listen at {}: {error}", path.display())
            }
        }
    }
}

impl std::error::Error for ServeError {}

/// What a test may change.
#[doc(hidden)]
#[derive(Default)]
pub struct Options {
    /// How long an idle thread with no subscriber stays open; the config
    /// file's when `None`.
    pub unload_delay: Option<Duration>,
    /// Stop once the server has had no client and no work this long, as a
    /// server the TUI started does (`koda serve --idle-exit-secs`); `None`
    /// runs until stopped.
    pub idle_exit: Option<Duration>,
    /// Whether something outside Koda keeps the server running
    /// ([`Lifetime::Managed`]).
    pub managed: bool,
    /// How long a request waits for an answer; the config file's when
    /// `None`.
    pub approval_wait: Option<Duration>,
    /// The clock the scheduled jobs go by; the computer's when `None`.
    pub clock: Option<Arc<dyn crate::scheduler::JobClock>>,
    /// How often it is looked at; Koda's own pace when `None`.
    pub job_tick: Option<Duration>,
}

/// How long a server runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifetime {
    /// Until it is stopped: `koda serve` in a terminal.
    UntilStopped,
    /// Until it has had no client and no work this long, too, as a server
    /// the TUI starts.
    UntilIdle(Duration),
    /// Until it is stopped, and something outside Koda (launchd) starts it
    /// again when it goes in any other way: `koda serve --managed`. Asked to
    /// make way for a newer Koda it says that it comes back, so the client
    /// waits for it instead of starting a server in its place.
    Managed,
}

/// Why a server ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// It was stopped, or had been idle long enough.
    Stopped,
    /// It made way for a newer Koda.
    ForUpdate,
}

/// Listen at `socket` until `stop` completes, a client asks it to stop or
/// its `lifetime` is over, then stop every thread and remove the socket.
/// New threads start from the config file.
pub async fn serve(
    args: ServeArgs,
    socket: PathBuf,
    lifetime: Lifetime,
    stop: impl Future<Output = ()> + Send,
) -> Result<Ended, ServeError> {
    // Every thread's MCP servers, files and clients count against one
    // process; macOS's default of 256 is reached with 15 to 25 threads
    // running MCP servers. Codex's app-server daemon raises it the same way.
    if let Err(e) = raise_open_file_limit() {
        tracing::warn!("koda serve: couldn't raise the open-file limit: {e}");
    }
    let options = Options {
        idle_exit: match lifetime {
            Lifetime::UntilIdle(idle) => Some(idle),
            Lifetime::UntilStopped | Lifetime::Managed => None,
        },
        managed: lifetime == Lifetime::Managed,
        ..Options::default()
    };
    serve_on(args, None, socket, options, stop).await
}

/// The soft open-file limit `koda serve` asks for, as Codex's app-server
/// daemon does (`app-server/src/managed_daemon.rs`).
const OPEN_FILE_LIMIT: libc::rlim_t = 4096;

/// The soft limit to set: [`OPEN_FILE_LIMIT`], never above the hard limit and
/// never below what the process already has.
fn open_file_target(soft: libc::rlim_t, hard: libc::rlim_t) -> libc::rlim_t {
    soft.max(hard.min(OPEN_FILE_LIMIT))
}

/// Raise this process's soft open-file limit to [`open_file_target`].
fn raise_open_file_limit() -> std::io::Result<()> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit fills in the rlimit it is given.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    let target = open_file_target(limit.rlim_cur, limit.rlim_max);
    if target == limit.rlim_cur {
        return Ok(());
    }
    limit.rlim_cur = target;
    // SAFETY: the soft limit asked for is at most the hard limit.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// [`serve`] with new threads starting from `config`, for tests that need
/// settings no key gives (a scripted server's address).
#[doc(hidden)]
pub async fn serve_with_config(
    args: ServeArgs,
    config: KodaConfig,
    socket: PathBuf,
    options: Options,
    stop: impl Future<Output = ()> + Send,
) -> Result<Ended, ServeError> {
    serve_on(args, Some(config), socket, options, stop).await
}

async fn serve_on(
    args: ServeArgs,
    config: Option<KodaConfig>,
    socket: PathBuf,
    options: Options,
    stop: impl Future<Output = ()> + Send,
) -> Result<Ended, ServeError> {
    let (listener, _lock) = bind(&socket)?;
    // Its threads' commands run as the user too, and must not be clients.
    koda_sandbox::protect_socket(&socket);
    let file = args.config_file.load().ok().map(|loaded| loaded.config);
    let approval_wait = options.approval_wait.unwrap_or_else(|| {
        file.as_ref()
            .and_then(|config| config.approval_wait_timeout_secs)
            .map_or(APPROVAL_WAIT, Duration::from_secs)
    });
    let unload_delay = match options.unload_delay {
        Some(delay) => delay,
        None => unload_delay(file.as_ref().and_then(|c| c.thread_unload_delay_secs))?,
    };
    let update_grace = update_grace(file.as_ref().and_then(|c| c.shutdown_grace_secs))?;
    let (router, launched, initialized) = start_router(
        args,
        config,
        &options,
        unload_delay,
        approval_wait,
        update_grace,
    )
    .await?;
    let handle = launched.requests.clone();
    let pump = spawn_pump(Arc::clone(&router), launched.events);
    let db = launched.db;
    if let Some(db) = &db {
        let settings = crate::scheduler::Settings {
            clock: options.clock.clone(),
            tick: options.job_tick,
        };
        crate::scheduler::start(&router, db.clone(), settings).await;
    }

    // Before any client, for a while: a client resuming one of these as it
    // opens would otherwise race the server's own resume. One whose model
    // server doesn't answer mustn't keep every client waiting, though: past
    // that, only its own resume is refused until it has opened.
    if tokio::time::timeout(REOPEN_WAIT, router.reopen_interrupted())
        .await
        .is_err()
    {
        tracing::warn!("koda serve: an interrupted thread is still opening; taking clients");
    }
    // For the same reason: a message that waited opens its thread.
    if let Some(db) = db {
        let delivered = crate::courier::Courier::start(&router, db);
        if tokio::time::timeout(REOPEN_WAIT, delivered).await.is_err() {
            tracing::warn!("koda serve: a thread is still opening for its message");
        }
    }

    tracing::info!("koda serve: listening at {}", socket.display());
    let own_uid = own_uid();
    let next_connection = AtomicU64::new(1);
    let mut connections = tokio::task::JoinSet::new();
    tokio::pin!(stop);
    // How often the idle exit is checked: a quarter of it, at most every 15 s.
    let mut idle_check = tokio::time::interval(
        options
            .idle_exit
            .map_or(Duration::from_secs(15), |idle| {
                (idle / 4).min(Duration::from_secs(15))
            })
            .max(Duration::from_millis(10)),
    );
    let mut idle_since: Option<std::time::Instant> = None;
    let mut asked_background = false;
    let ended = loop {
        // In this order: a stop, then a client connecting or leaving, and
        // the idle check last, so a client that connects as the idle limit
        // passes is served, not shut out.
        tokio::select! {
            biased;
            () = &mut stop => break Ended::Stopped,
            () = router.stop_requested.notified() => {
                tracing::info!("koda serve: a client asked it to stop");
                break if router.plain_stop.load(Ordering::Relaxed) {
                    Ended::Stopped
                } else {
                    Ended::ForUpdate
                };
            }
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    if !from_own_user(&stream, own_uid) {
                        continue;
                    }
                    let id = next_connection.fetch_add(1, Ordering::Relaxed);
                    connections.spawn(connection(
                        id,
                        stream,
                        Arc::clone(&router),
                        initialized.clone(),
                    ));
                }
                Err(e) => {
                    // Too many open files, say: wait before trying again,
                    // as Codex does, rather than spin.
                    tracing::warn!("koda serve: accepting a connection failed: {e}");
                    tokio::time::sleep(ACCEPT_RETRY).await;
                }
            },
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            _ = idle_check.tick(), if options.idle_exit.is_some() => {
                // What runs in the background only the host knows. Asked each
                // time: its last answer stands until the thread's unload delay
                // is up, which can be a day. Then round once more, for a client
                // that connected meanwhile.
                if connections.is_empty() && !asked_background {
                    router.ask_about_background().await;
                    asked_background = true;
                    idle_check.reset_immediately();
                    continue;
                }
                asked_background = false;
                // A scheduled job waits for its time.
                let idle = connections.is_empty()
                    && router.busy_reason(None).is_none()
                    && !router.jobs.active();
                if idle_limit_passed(idle, &mut idle_since, options.idle_exit) {
                    break Ended::Stopped;
                }
            }
        }
    };

    shutdown(&router, launched.host, handle, pump, connections).await;
    let _ = std::fs::remove_file(&socket);
    Ok(ended)
}

/// Open the host, say `initialize` to it as a client of its own, and build
/// the router in front of it. With the host's launch, and the answer
/// `initialize` gave, which each connection is told.
async fn start_router(
    args: ServeArgs,
    config: Option<KodaConfig>,
    options: &Options,
    unload_delay: Duration,
    approval_wait: Duration,
    update_grace: Duration,
) -> Result<(Arc<Router>, crate::in_process::Launched, Value), ServeError> {
    let config_file = args.config_file.clone();
    let jobs = Arc::new(crate::scheduler::Jobs::default());
    let launched = launch(
        HostStart {
            config_file: args.config_file,
            project_root: args.project_root,
            home: args.home,
            jobs: Some(Arc::clone(&jobs)),
        },
        config,
        None,
    )
    .await
    .map_err(ServeError::Start)?;
    let handle = launched.requests.clone();
    let initialized = handle
        .request::<methods::Initialize>(koda_protocol::initialize::InitializeParams {
            client_info: koda_protocol::initialize::ClientInfo {
                name: "koda-serve".to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                title: None,
            },
            capabilities: None,
        })
        .await
        .map_err(ServeError::Start)?;
    let initialized = serde_json::to_value(initialized).unwrap_or_default();

    let home = config_file.path().parent().unwrap_or(Path::new("."));
    let home = home.to_path_buf();
    let router = Arc::new_cyclic(|router: &std::sync::Weak<Router>| Router {
        state: Mutex::default(),
        handle,
        config_file,
        recognition: {
            let router = std::sync::Weak::clone(router);
            let tell = move |notice| {
                if let Some(router) = router.upgrade() {
                    router.tell_all(notice);
                }
            };
            Arc::new(crate::dictation::Recognition::new(
                &home,
                launched.db.clone(),
                Box::new(tell),
            ))
        },
        unload_delay,
        approval_wait,
        update_grace,
        managed: options.managed,
        stopping: tokio::sync::watch::Sender::new(false),
        stop_requested: tokio::sync::Notify::new(),
        plain_stop: AtomicBool::new(false),
        jobs,
        #[cfg(test)]
        at_the_lock: std::sync::atomic::AtomicUsize::new(0),
    });
    Ok((router, launched, initialized))
}

/// Forward the host's messages to the clients they are for.
fn spawn_pump(
    router: Arc<Router>,
    mut events: tokio::sync::mpsc::UnboundedReceiver<crate::events::Outgoing>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(message) = events.recv().await {
            // A thread's answer to a join, in its place among the
            // thread's messages.
            if let crate::events::Outgoing::Joined {
                token,
                thread,
                replay,
            } = message
            {
                let replay = replay
                    .iter()
                    .filter_map(|message| message.to_json().ok())
                    .collect();
                router.joined(token, *thread, replay);
                continue;
            }
            // A sub-agent's thread: its turn goes to its parent's clients.
            if let crate::events::Outgoing::ChildThread {
                thread_id,
                parent_thread_id,
            } = message
            {
                router.child_thread(thread_id, parent_thread_id);
                continue;
            }
            match message.to_json() {
                Ok(line) => router.deliver(line),
                Err(e) => tracing::error!("koda serve: a message didn't encode: {e}"),
            }
        }
    })
}

/// Whether the connection is from the user the server runs as; any other is
/// refused.
fn from_own_user(stream: &UnixStream, own_uid: u32) -> bool {
    match stream.peer_cred() {
        Ok(peer) if peer.uid() == own_uid => true,
        Ok(peer) => {
            tracing::warn!("koda serve: refused a connection from user {}", peer.uid());
            false
        }
        Err(e) => {
            tracing::warn!("koda serve: refused a connection with no credentials: {e}");
            false
        }
    }
}

/// Note one idle check, and whether the server has been idle for `limit`.
fn idle_limit_passed(
    idle: bool,
    idle_since: &mut Option<std::time::Instant>,
    limit: Option<Duration>,
) -> bool {
    match (idle, *idle_since) {
        (false, _) => *idle_since = None,
        (true, None) => *idle_since = Some(std::time::Instant::now()),
        (true, Some(since)) => {
            if limit.is_some_and(|limit| since.elapsed() >= limit) {
                tracing::info!("koda serve: idle, stopping");
                return true;
            }
        }
    }
    false
}

/// Stop the host, then the clients' connections, each within its time.
async fn shutdown(
    router: &Router,
    host: tokio::task::JoinHandle<()>,
    handle: RequestHandle,
    pump: tokio::task::JoinHandle<()>,
    mut connections: tokio::task::JoinSet<()>,
) {
    tracing::info!("koda serve: stopping");
    router.stopping.send_replace(true);
    router.jobs.stop().await;
    stop_host(&handle.commands, host).await;
    drop(handle);
    let _ = tokio::time::timeout(Duration::from_secs(5), pump).await;
    router.close_all();
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    connections.abort_all();
}

/// The user this process runs as.
fn own_uid() -> u32 {
    // SAFETY: `geteuid` has no preconditions and can't fail.
    unsafe { libc::geteuid() }
}

/// Wait until no server holds `socket`, as one that found it in use. It
/// looks at the lock, not through a connection, which would count as a
/// client and keep the other server from ever being idle.
pub async fn wait_until_free(socket: &Path) {
    let lock = socket.with_file_name(LOCK_FILE);
    let held = || {
        std::fs::File::open(&lock).is_ok_and(|file| {
            matches!(
                file.try_lock_shared(),
                Err(std::fs::TryLockError::WouldBlock)
            )
        })
    };
    while held() {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Make the socket's folder private, take the lock, clear a stale socket and
/// listen, as Codex's `bind_private_daemon_socket` does. The lock is held
/// until the returned file drops.
fn bind(socket: &Path) -> Result<(UnixListener, std::fs::File), ServeError> {
    let failed = |error: std::io::Error| ServeError::Socket {
        path: socket.to_path_buf(),
        error,
    };
    let folder = socket
        .parent()
        .ok_or_else(|| failed(std::io::Error::other("the socket has no folder")))?;
    match std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)
    {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(failed(e)),
    }
    // Nobody else may put a socket where clients look for Koda's.
    let meta = std::fs::metadata(folder).map_err(failed)?;
    if !meta.is_dir() || meta.uid() != own_uid() || meta.mode() & 0o022 != 0 {
        return Err(failed(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "{} must be a folder only you can change (chmod 700)",
                folder.display()
            ),
        )));
    }
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join(LOCK_FILE))
        .map_err(failed)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            return Err(ServeError::InUse(socket.to_path_buf()));
        }
        Err(std::fs::TryLockError::Error(e)) => return Err(failed(e)),
    }
    // With the lock held, a socket left here is a crashed server's.
    match std::fs::symlink_metadata(socket) {
        Ok(meta) if meta.file_type().is_socket() => {
            std::fs::remove_file(socket).map_err(failed)?;
        }
        Ok(_) => {
            return Err(failed(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "something that isn't a socket is in the way",
            )));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(failed(e)),
    }
    let listener = UnixListener::bind(socket).map_err(failed)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600)).map_err(failed)?;
    Ok((listener, lock))
}

/// The thread a message belongs to: `threadId`, or the thread itself
/// for `thread/started`.
fn thread_of(message: &Value) -> Option<&str> {
    let params = &message["params"];
    params["threadId"]
        .as_str()
        .or_else(|| params["thread"]["id"].as_str())
}

/// A client waiting to join an open thread: who, and the request to
/// answer.
struct Joining {
    connection: u64,
    request: RequestId,
}

/// The stored thread `stored` (with its turns) as it runs now: what
/// `live` says of its model, provider, window, mode, tools and repository.
fn with_live(mut stored: Value, live: Option<&Value>) -> Value {
    if let Some(live) = live {
        for key in [
            "model",
            "modelProvider",
            "contextWindow",
            "mode",
            "tools",
            "gitInfo",
            "instructionSources",
        ] {
            if !live[key].is_null() {
                stored[key] = live[key].clone();
            }
        }
    }
    stored
}

/// Which connections get which messages.
pub(crate) struct Router {
    state: Mutex<RouterState>,
    pub(crate) handle: RequestHandle,
    /// The way to the scheduler of the jobs.
    pub(crate) jobs: Arc<crate::scheduler::Jobs>,
    /// The server's config file, which `command/exec` takes its sandbox
    /// settings from, as the host's threads do.
    config_file: koda_config::ConfigFile,
    /// Speech recognition, one for every client.
    recognition: Arc<crate::dictation::Recognition>,
    unload_delay: Duration,
    /// How long a request waits for an answer before Koda answers no.
    approval_wait: Duration,
    /// How long, making way for a newer Koda, background work holds it
    /// (`shutdown_grace_secs`, [`UPDATE_GRACE`] when unset).
    update_grace: Duration,
    /// Whether the server comes back by itself after making way
    /// ([`Lifetime::Managed`]).
    managed: bool,
    /// Set once the server stops: every connection ends.
    stopping: tokio::sync::watch::Sender<bool>,
    /// A client asked the server to stop (`serve/stop`): see
    /// [`Router::request_stop`].
    stop_requested: tokio::sync::Notify,
    /// Whether a client asked for a plain stop, not to make way for a newer
    /// Koda.
    plain_stop: AtomicBool,
    /// How many threads are taking the state's lock, for a test that has to
    /// know another thread has reached it.
    #[cfg(test)]
    at_the_lock: std::sync::atomic::AtomicUsize,
}

#[derive(Default)]
struct RouterState {
    /// Connections that sent `initialize`.
    connections: HashMap<u64, Arc<Outbox>>,
    /// Each open thread's subscribers.
    subscribers: HashMap<String, HashSet<u64>>,
    /// What a thread sent while not open here: a new thread's first
    /// messages, before its connection has the answer that subscribes it.
    held: HashMap<String, Vec<String>>,
    /// Threads being opened again that are still in `open`, as the host closed
    /// them by itself, and by how many clients: what one says is held as well.
    opened_again: HashMap<String, usize>,
    /// Threads with a turn running.
    running: HashSet<String>,
    /// Bumped whenever a thread gains a subscriber or a turn, so a pending
    /// unload knows it's stale.
    activity: HashMap<String, u64>,
    /// Threads open in the host.
    open: HashSet<String>,
    /// Each thread's requests nobody has answered yet: their ids and
    /// lines, oldest first, for a client that attaches.
    pending: HashMap<String, Vec<(Value, String)>>,
    /// Each open thread as it runs (`thread/started`, then its settings
    /// as they change), for a client that attaches.
    live: HashMap<String, Value>,
    /// Clients waiting for an open thread's answer to join it, by token.
    joining: HashMap<u64, Joining>,
    /// The wait on each request nobody has answered, by its id as JSON.
    timers: HashMap<String, tokio::task::AbortHandle>,
    /// The last join token given.
    next_join: u64,
    /// The newer version this server makes way for once its running turns
    /// end (`serve/stop` with `forUpdate` and `afterTurns`): new turns are
    /// refused until then.
    update: Option<String>,
    /// Making way, the grace for background work has run out: from then on
    /// only running turns and waiting requests hold the server back.
    grace_over: bool,
    /// Threads deleted, or archived and not brought back: closed in the
    /// host, with no client to come for what their last moments still send.
    closed: HashSet<String>,
    /// Threads the server is opening by itself ([`Router::reopen`]).
    reopening: HashSet<String>,
    /// Sub-agents' threads, each with the thread that started it, whose
    /// clients hear its turns, as Codex subscribes a parent's connections
    /// to a new child thread.
    parents: HashMap<String, String>,
    /// Threads that the host last said have background agents or
    /// commands running, which stopping the server would cut short: asked
    /// of a thread with no client before it is closed
    /// ([`Router::unload_if_idle`]), and of every open one when a newer
    /// Koda asks it to make way ([`Router::ask_about_background`]).
    background: HashSet<String>,
    /// Threads that a scheduled job's run goes on in, which the scheduler
    /// hears.
    job_threads: HashMap<String, JobThread>,
    /// Scheduled runs that were claimed and whose turn hasn't been seen, by id,
    /// with that turn once it is known.
    runs_starting: HashMap<String, Option<String>>,
}

/// A thread that scheduled runs work in.
#[derive(Default)]
struct JobThread {
    /// The runs: one, or a second that comes as the first is let go.
    runs: HashSet<String>,
    /// The last turn that began in it.
    turn: Option<String>,
}

/// A claimed run, which counts as work until its turn is seen, or it is dropped
/// without one.
pub(crate) struct Claimed {
    router: Arc<Router>,
    run_id: String,
}

impl Claimed {
    /// Its turn is `turn_id`. The answer that says so can come before the router
    /// has seen the turn begin.
    pub(crate) fn has_turn(&self, turn_id: &str) {
        let mut state = self.router.lock();
        let seen = |thread: &JobThread| thread.turn.as_deref() == Some(turn_id);
        if !state.job_threads.values().any(seen)
            && let Some(turn) = state.runs_starting.get_mut(&self.run_id)
        {
            *turn = Some(turn_id.to_string());
        }
    }
}

impl Drop for Claimed {
    fn drop(&mut self) {
        let mut state = self.router.lock();
        if state.runs_starting.get(&self.run_id) == Some(&None) {
            state.runs_starting.remove(&self.run_id);
            self.router.stop_if_done(&state);
        }
    }
}

/// What changes the list of threads, which goes to every client, as Codex
/// sends a thread's start, rename, delete, archive and status to every
/// connection: a client that lists threads hears of ones another client
/// makes, and of what each is doing.
const TOLD_TO_EVERYONE: &[&str] = &[
    "thread/started",
    "thread/name/updated",
    "thread/project/updated",
    "thread/summary/updated",
    "thread/deleted",
    "thread/archived",
    "thread/unarchived",
    "thread/status/changed",
];

impl RouterState {
    /// The outboxes of the connections subscribed to `thread`.
    fn subscribers_of(&self, thread: &str) -> Vec<Arc<Outbox>> {
        self.subscribers
            .get(thread)
            .into_iter()
            .flatten()
            .filter_map(|id| self.connections.get(id).cloned())
            .collect()
    }

    /// Thread `thread` is no longer open in the host: its subscribers,
    /// its waiting requests and what it ran with go.
    fn forget(&mut self, thread: &str) {
        self.subscribers.remove(thread);
        self.activity.remove(thread);
        self.open.remove(thread);
        self.running.remove(thread);
        self.held.remove(thread);
        for (id, _) in self.pending.remove(thread).unwrap_or_default() {
            if let Some(timer) = self.timers.remove(&id.to_string()) {
                timer.abort();
            }
        }
        self.live.remove(thread);
        self.job_threads.remove(thread);
        self.parents.retain(|_, parent| parent != thread);
        self.background.remove(thread);
    }

    /// Whether `thread` has nobody and nothing going on that the router
    /// sees: no subscriber, no running turn, no job's run about to begin one,
    /// and no request waiting for an answer, as Codex counts a thread with a
    /// pending approval or question as active. Its background work is the
    /// host's to say.
    fn idle(&self, thread: &str) -> bool {
        self.subscribers.get(thread).is_none_or(HashSet::is_empty)
            && !self.running.contains(thread)
            && !self.waits(thread)
            && !self.job_threads.contains_key(thread)
    }

    /// Whether `thread` waits for an answer to a request.
    fn waits(&self, thread: &str) -> bool {
        self.pending
            .get(thread)
            .is_some_and(|pending| !pending.is_empty())
    }
}

/// Requests that start a turn, which a server making way for a newer Koda
/// refuses, as Codex's draining app-server refuses new turns. A goal set
/// on an idle thread starts one, and so does compaction.
const TURN_ADMISSIONS: &[&str] = &[
    "turn/start",
    "review/start",
    "thread/compact/start",
    "thread/goal/set",
    "job/run",
];

/// Whether `request` is one of [`TURN_ADMISSIONS`]. A goal that is paused, or
/// set to anything but active, starts nothing.
fn starts_a_turn(request: &rpc::Request) -> bool {
    let status = || request.params.as_ref()?.get("status")?.as_str();
    TURN_ADMISSIONS.contains(&request.method.as_str())
        && (request.method != "thread/goal/set" || status().is_none_or(|s| s == "active"))
}

/// Scheduled runs about to begin, and threads with a turn running, a request
/// waiting, or (until the grace for it has run out) background agents or
/// commands the host last said were running: the work that making way for a newer Koda would cut short, as
/// Claude Code's supervisor leaves a working thread alone when it moves
/// threads to an updated version.
fn working(state: &RouterState) -> u32 {
    let mut working: HashSet<&String> = state.running.iter().collect();
    working.extend(
        state
            .pending
            .iter()
            .filter(|(_, pending)| !pending.is_empty())
            .map(|(thread, _)| thread),
    );
    if !state.grace_over {
        working.extend(state.background.iter());
    }
    u32::try_from(working.len() + state.runs_starting.len()).unwrap_or(u32::MAX)
}

/// Why a thread the server is opening by itself can't be resumed yet.
fn reopening_error() -> ErrorObject {
    ErrorObject {
        code: codes::INVALID_REQUEST,
        message: format!(
            "{} and waits for its model server or an MCP server. Try again in a moment.",
            koda_protocol::thread::REOPENING
        ),
        data: None,
    }
}

/// The error a draining server answers a new turn with, Codex's.
fn draining_error() -> ErrorObject {
    ErrorObject {
        code: codes::INVALID_REQUEST,
        message: koda_protocol::serve::DRAINING_MESSAGE.to_string(),
        data: Some(serde_json::json!({ "reason": koda_protocol::serve::DRAINING_REASON })),
    }
}

/// A client opens a thread again that the host closed by itself: what the thread
/// says as it opens is held for it ([`RouterState::opened_again`]).
struct OpenedAgain {
    router: Arc<Router>,
    thread: String,
}

impl OpenedAgain {
    fn new(router: &Arc<Router>, thread: &str) -> Self {
        let mut state = router.lock();
        *state.opened_again.entry(thread.to_string()).or_default() += 1;
        Self {
            router: Arc::clone(router),
            thread: thread.to_string(),
        }
    }
}

impl Drop for OpenedAgain {
    fn drop(&mut self) {
        let mut state = self.router.lock();
        let left = state.opened_again.get_mut(&self.thread).map(|clients| {
            *clients -= 1;
            *clients
        });
        if left == Some(0) {
            state.opened_again.remove(&self.thread);
            state.held.remove(&self.thread);
        }
    }
}

impl Router {
    fn lock(&self) -> MutexGuard<'_, RouterState> {
        #[cfg(test)]
        self.at_the_lock.fetch_add(1, Ordering::SeqCst);
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        #[cfg(test)]
        self.at_the_lock.fetch_sub(1, Ordering::SeqCst);
        state
    }

    /// Count `connection` among the server's clients and queue its
    /// `initialize` answer, then the config file's warnings, in one step.
    /// A client that has its answer is one `serve/stop` counts and one that
    /// hears what every client is told; queued first, the answer could reach
    /// it a moment before either held. Codex queues the answer and marks
    /// the connection initialized with nothing between, on the one queue
    /// its messages leave by.
    fn admit(&self, connection: u64, outbox: &Arc<Outbox>, answer: String) {
        let warnings = self.config_warnings();
        let mut state = self.lock();
        state.connections.insert(connection, Arc::clone(outbox));
        outbox.push(answer);
        for warning in warnings {
            outbox.push(warning);
        }
    }

    /// The config file's warnings as it is now: a server may run for days, and
    /// what it warned of at its start is often put right through it. None for a
    /// file that can't be read, which opening a thread reports.
    fn config_warnings(&self) -> Vec<String> {
        let Ok(loaded) = crate::config_file::load_config(&self.config_file) else {
            return Vec::new();
        };
        crate::config_file::warnings(&self.config_file, &loaded)
            .into_iter()
            .map(koda_protocol::ServerNotification::ConfigWarning)
            .filter_map(|warning| {
                crate::events::Outgoing::Notification(warning)
                    .to_json()
                    .ok()
            })
            .collect()
    }

    /// Note what a message of `thread` changes: a request waiting for an
    /// answer, one resolved, the thread's live state, its running turn.
    fn track(
        self: &Arc<Self>,
        state: &mut RouterState,
        thread: &str,
        method: &str,
        value: &Value,
        line: &str,
    ) {
        // A request waits until a client answers it, Koda resolves it, or
        // the wait runs out; a client that attaches is sent it again.
        if value.get("id").is_some() && !method.is_empty() {
            state
                .pending
                .entry(thread.to_string())
                .or_default()
                .push((value["id"].clone(), line.to_string()));
            // Waiting on an answer keeps the thread open, as a turn does.
            *state.activity.entry(thread.to_string()).or_default() += 1;
            self.answer_no_after_wait(state, thread, value["id"].clone());
        }
        if method == "serverRequest/resolved" {
            let resolved = &value["params"]["requestId"];
            if let Some(pending) = state.pending.get_mut(thread) {
                pending.retain(|(id, _)| id != resolved);
            }
            if let Some(timer) = state.timers.remove(&resolved.to_string()) {
                timer.abort();
            }
        }
        match method {
            "thread/started" => {
                state
                    .live
                    .insert(thread.to_string(), value["params"]["thread"].clone());
            }
            "thread/settings/updated" => {
                if let Some(live) = state.live.get_mut(thread) {
                    let settings = &value["params"]["threadSettings"];
                    live["model"] = settings["model"].clone();
                    live["modelProvider"] = settings["modelProvider"].clone();
                    live["contextWindow"] = settings["contextWindow"].clone();
                    live["mode"] = settings["mode"].clone();
                }
            }
            "turn/started" => {
                state.running.insert(thread.to_string());
                *state.activity.entry(thread.to_string()).or_default() += 1;
            }
            "turn/completed" => {
                state.running.remove(thread);
            }
            _ => {}
        }
    }

    /// Send one of the host's messages to whoever should have it.
    fn deliver(self: &Arc<Self>, line: String) {
        let value: Value = serde_json::from_str(&line).unwrap_or_default();
        let method = value["method"].as_str().unwrap_or_default();
        let thread = thread_of(&value).map(str::to_string);
        let mut state = self.lock();
        let Some(thread) = thread else {
            match method {
                // Each client has its own as it is admitted.
                "configWarning" => return,
                "job/updated" | "job/deleted" => {
                    self.jobs.tell(crate::scheduler::Heard::Changed);
                }
                _ => {}
            }
            for outbox in state.connections.values() {
                outbox.push(line.clone());
            }
            return;
        };
        // A sub-agent's thread: to its parent's clients, as its parent's
        // own messages go, without counting as a thread of its own here
        // (it isn't open, runs no turn of the host's and asks nothing: its
        // approvals are asked in its parent).
        if let Some(parent) = state.parents.get(&thread).cloned() {
            if state.closed.contains(&parent) {
                return;
            }
            let subscribers = state.subscribers_of(&parent);
            if !subscribers.is_empty() {
                for outbox in subscribers {
                    outbox.push(line.clone());
                }
            } else if !state.open.contains(&parent) {
                let held = state.held.entry(parent).or_default();
                if held.len() < HELD_LIMIT {
                    held.push(line);
                }
            }
            return;
        }
        // A thread deleted or archived was closed first, with everything
        // it had to say sent before. What still comes of it (a turn that
        // took too long to stop, a background agent's request withdrawn as
        // it goes) has nobody to go to, and isn't kept for a client to come.
        if state.closed.contains(&thread) && !TOLD_TO_EVERYONE.contains(&method) {
            return;
        }
        let waited = state.waits(&thread);
        self.track(&mut state, &thread, method, &value, &line);
        Self::track_job_turn(&mut state, &thread, method, &value);
        self.tell_scheduler(&state, &thread, method, &value, waited);
        // Making way for a newer Koda: the last turn has ended, or the last
        // request been answered. This message still goes out first. Within
        // the grace for background work the drain's watch decides
        // ([`Router::watch_drain`]): what the router last heard of that work
        // may be stale, as the turn just ended may have started an agent.
        self.stop_if_done(&state);
        if TOLD_TO_EVERYONE.contains(&method) {
            match method {
                // Closed in the host: nobody is subscribed to it any more,
                // as Codex drops a thread's subscriptions, and an archived
                // one brought back is opened again by `thread/resume`,
                // not joined.
                "thread/deleted" | "thread/archived" => {
                    if state.job_threads.contains_key(&thread) {
                        self.jobs.tell(crate::scheduler::Heard::Changed);
                    }
                    state.forget(&thread);
                    state.closed.insert(thread.clone());
                }
                "thread/unarchived" => {
                    state.closed.remove(&thread);
                }
                _ => {}
            }
            for outbox in state.connections.values() {
                outbox.push(line.clone());
            }
            return;
        }
        let subscribers = state.subscribers_of(&thread);
        let heard = !subscribers.is_empty();
        for outbox in subscribers {
            outbox.push(line.clone());
        }
        let opening = state.opened_again.contains_key(&thread);
        if opening || (!heard && !state.open.contains(&thread)) {
            let held = state.held.entry(thread.clone()).or_default();
            if held.len() < HELD_LIMIT {
                held.push(line);
            } else {
                tracing::warn!("koda serve: dropped a message for thread {thread}, not open here");
            }
        } else if !heard && value.get("id").is_some() {
            tracing::info!("koda serve: {method} waits for a client of thread {thread}");
        }
        // The turn has ended, or the request been answered: once nothing
        // else goes on, the unload delay starts from now.
        if method == "turn/completed" || method == "serverRequest/resolved" {
            drop(state);
            self.unload_if_idle(&thread);
        }
    }

    /// Tell the scheduler what a message says of a job's run, and whether the
    /// thread now waits for an answer, where it `waited` for one or not.
    fn tell_scheduler(
        &self,
        state: &RouterState,
        thread: &str,
        method: &str,
        value: &Value,
        waited: bool,
    ) {
        let has_run = state.job_threads.contains_key(thread);
        if let Some(heard) = crate::scheduler::overheard(has_run, thread, method, value) {
            self.jobs.tell(heard);
        }
        let waits = state.waits(thread);
        if waits != waited && has_run {
            self.jobs.tell(crate::scheduler::Heard::Waits {
                thread_id: thread.to_string(),
                waits,
            });
        }
    }

    /// Whether the server stops.
    pub(crate) fn is_stopping(&self) -> bool {
        *self.stopping.borrow()
    }

    /// Whether the server makes way for a newer Koda.
    pub(crate) fn making_way(&self) -> bool {
        self.lock().update.is_some()
    }

    /// Whether the host has `thread` open.
    pub(crate) fn is_open(&self, thread: &str) -> bool {
        self.lock().open.contains(thread)
    }

    /// Whether `thread` has a turn running or a request waiting, or is being
    /// opened by the server itself.
    pub(crate) fn in_use(&self, thread: &str) -> bool {
        let state = self.lock();
        state.running.contains(thread) || state.waits(thread) || state.reopening.contains(thread)
    }

    /// Have the scheduler hear `thread`, which a job's run begins in, and
    /// keep it open meanwhile as work does.
    pub(crate) fn listen(&self, thread: &str, run_id: &str) {
        let mut state = self.lock();
        let job_thread = state.job_threads.entry(thread.to_string()).or_default();
        job_thread.runs.insert(run_id.to_string());
        *state.activity.entry(thread.to_string()).or_default() += 1;
    }

    /// Scheduled run `id` was claimed: work that nothing may cut short, though
    /// it has no thread yet.
    pub(crate) fn run_starts(self: &Arc<Self>, id: &str) -> Claimed {
        self.lock().runs_starting.insert(id.to_string(), None);
        Claimed {
            router: Arc::clone(self),
            run_id: id.to_string(),
        }
    }

    /// Note the turn that began or ended in a run's thread.
    fn track_job_turn(state: &mut RouterState, thread: &str, method: &str, value: &Value) {
        if !matches!(method, "turn/started" | "turn/completed") {
            return;
        }
        if let Some(job_thread) = state.job_threads.get_mut(thread)
            && let Some(turn) = value["params"]["turn"]["id"].as_str()
        {
            job_thread.turn = Some(turn.to_string());
            state
                .runs_starting
                .retain(|_, starting| starting.as_deref() != Some(turn));
        }
    }

    /// Whether the router has seen turn `turn_id` begin in `thread`.
    pub(crate) fn job_turn_seen(&self, thread: &str, turn_id: &str) -> bool {
        let state = self.lock();
        let job_thread = state.job_threads.get(thread);
        job_thread.is_some_and(|thread| thread.turn.as_deref() == Some(turn_id))
    }

    /// Making way for a newer Koda with the grace for background work over:
    /// stop once nothing works.
    fn stop_if_done(&self, state: &RouterState) {
        if state.update.is_some() && state.grace_over && working(state) == 0 {
            self.request_stop(Ended::ForUpdate);
        }
    }

    /// Run `run_id` in `thread` is over.
    pub(crate) fn stop_listening(self: &Arc<Self>, thread: &str, run_id: &str) {
        {
            let mut state = self.lock();
            state.runs_starting.remove(run_id);
            if let Some(job_thread) = state.job_threads.get_mut(thread) {
                job_thread.runs.remove(run_id);
                if job_thread.runs.is_empty() {
                    state.job_threads.remove(thread);
                }
            }
            self.stop_if_done(&state);
        }
        self.unload_if_idle(thread);
    }

    /// Whether background agents or commands run in `thread`, or one's end is
    /// still to be told to its model.
    pub(crate) async fn works_in_background(&self, thread: &str) -> bool {
        let (reply, busy) = oneshot::channel();
        let asked = HostCommand::BackgroundWork {
            thread_id: thread.to_string(),
            reply,
        };
        self.handle.commands.send(asked).await.is_ok() && busy.await.unwrap_or(false)
    }

    /// The host opened `thread` with no client: nobody comes for what it said
    /// as it opened, and it closes by the idle rule.
    pub(crate) fn opened(self: &Arc<Self>, thread: &str) {
        {
            let mut state = self.lock();
            state.open.insert(thread.to_string());
            state.closed.remove(thread);
            state.held.remove(thread);
            *state.activity.entry(thread.to_string()).or_default() += 1;
        }
        self.unload_if_idle(thread);
    }

    /// Open the threads whose background agents the server before this one
    /// cut off as it stopped, with no client, so the agents go on at once
    /// ([`crate::thread::carry_over`]), as Codex's daemon resumes the
    /// threads it snapshotted as it starts and Claude Code carries
    /// background agents over to a thread's next process. Each closes by
    /// the idle rule once its agents are done and their finish is told.
    async fn reopen_interrupted(self: &Arc<Self>) {
        let (reply, threads) = oneshot::channel();
        let asked = HostCommand::Interrupted { reply };
        if self.handle.commands.send(asked).await.is_err() {
            return;
        }
        let threads = threads.await.unwrap_or_default();
        self.lock().reopening.extend(threads.iter().cloned());
        // Each by itself, and on when the wait for them is given up.
        let mut opening = tokio::task::JoinSet::new();
        for thread in threads {
            let router = Arc::clone(self);
            // On its own, since giving up on the set would end what is in it.
            opening.spawn(tokio::spawn(async move { router.reopen(&thread).await }));
        }
        while opening.join_next().await.is_some() {}
    }

    /// Open `thread` with no client.
    async fn reopen(self: &Arc<Self>, thread: &str) {
        let resumed = self
            .handle
            .request::<methods::ThreadResume>(koda_protocol::thread::ThreadResumeParams {
                thread_id: thread.to_string(),
                ..Default::default()
            })
            .await;
        let mut state = self.lock();
        state.reopening.remove(thread);
        match resumed {
            Ok(_) => {
                tracing::info!(
                    "koda serve: opened thread {thread} for its interrupted background agents"
                );
                drop(state);
                self.opened(thread);
            }
            Err(e) => tracing::warn!(
                "koda serve: couldn't open thread {thread} for its interrupted background \
                 agents: {e}"
            ),
        }
    }

    /// Thread `child` is a sub-agent's of thread `parent`: its messages
    /// go to `parent`'s clients from now on.
    fn child_thread(&self, child: String, parent: String) {
        self.lock().parents.insert(child, parent);
    }

    /// Subscribe `connection` to `thread`, sending it what the thread
    /// held. A connection that ended while the thread was opening for it
    /// can't subscribe: the thread is open with nobody, and closes by the
    /// idle rule, where it would otherwise count as in use for good.
    fn subscribe(self: &Arc<Self>, connection: u64, thread: &str) {
        {
            let mut state = self.lock();
            state.open.insert(thread.to_string());
            // Archived here once, and brought back by another Koda: what it
            // says is heard again.
            state.closed.remove(thread);
            *state.activity.entry(thread.to_string()).or_default() += 1;
            let held = state.held.remove(thread).unwrap_or_default();
            if let Some(outbox) = state.connections.get(&connection).cloned() {
                let new = state
                    .subscribers
                    .entry(thread.to_string())
                    .or_default()
                    .insert(connection);
                // One from before the thread was opened again has heard it.
                for line in held.into_iter().filter(|_| new) {
                    outbox.push(line);
                }
                return;
            }
        }
        tracing::info!("koda serve: thread {thread} opened for a client that has left");
        self.unload_if_idle(thread);
    }

    /// Why stopping now would lose something, if it would: a thread with a
    /// client, a running turn, a request waiting or background work the
    /// host has said is running, a download, or a client other than `asking`. An open
    /// thread with none of those is stored and opens again as it was, as Claude Code's supervisor moves idle threads over.
    fn busy_reason(&self, asking: Option<u64>) -> Option<String> {
        let state = self.lock();
        let working = state
            .open
            .iter()
            .find(|thread| !state.idle(thread) || state.background.contains(*thread));
        if let Some(thread) = working {
            return Some(format!("thread {thread} is in use"));
        }
        if !state.runs_starting.is_empty() {
            return Some("a scheduled job is starting".into());
        }
        if self.recognition.is_busy() {
            return Some("the model for dictation is being downloaded".into());
        }
        let others = state
            .connections
            .keys()
            .filter(|id| Some(**id) != asking)
            .count();
        (others > 0).then(|| format!("{others} other client(s) connected"))
    }

    /// Start joining `connection` to `thread` if the host has it open, as
    /// Codex subscribes a client that resumes a loaded thread: the token
    /// the thread's answer will carry ([`Self::joined`]).
    fn begin_join(&self, connection: u64, thread: &str, request: RequestId) -> Option<u64> {
        let mut state = self.lock();
        if !state.open.contains(thread) {
            return None;
        }
        // Someone wants it: a pending unload is stale.
        *state.activity.entry(thread.to_string()).or_default() += 1;
        state.next_join += 1;
        let token = state.next_join;
        state.joining.insert(
            token,
            Joining {
                connection,
                request,
            },
        );
        Some(token)
    }

    /// Ask the host to let a client join `thread` with `token`. `None` if the host
    /// has stopped.
    async fn ask_to_join(
        &self,
        thread: &str,
        token: u64,
    ) -> Option<oneshot::Receiver<Result<(), ErrorObject>>> {
        let (reply, answer) = oneshot::channel();
        let join = HostCommand::Join {
            thread_id: thread.to_string(),
            token,
            reply,
        };
        self.handle.commands.send(join).await.ok()?;
        Some(answer)
    }

    /// Hand `request` to the host. `None` if the host has stopped.
    async fn ask(
        &self,
        request: rpc::Request,
        client: Option<Arc<str>>,
    ) -> Option<oneshot::Receiver<crate::host::Answer>> {
        let (reply, answer) = oneshot::channel();
        let command = HostCommand::Request {
            request,
            reply,
            client,
        };
        self.handle.commands.send(command).await.ok()?;
        Some(answer)
    }

    /// Send connection `id` the host's `answer` to `request`.
    async fn answer(
        self: &Arc<Self>,
        id: u64,
        outbox: &Outbox,
        request: &rpc::Request,
        answer: Result<crate::host::Answer, oneshot::error::RecvError>,
    ) {
        let method = &request.method;
        let request_id = request.id.clone();
        let mut after = None;
        let line = match answer {
            Ok(Ok(result)) => {
                // A connection subscribes to the threads it
                // opens, before it hears the answer.
                if (method == methods::ThreadStart::NAME
                    || method == methods::ThreadResume::NAME
                    || method == methods::ThreadFork::NAME)
                    && let Some(thread) = result["thread"]["id"].as_str()
                {
                    self.subscribe(id, thread);
                }
                after = crate::host::after_answer(method, &result);
                serde_json::to_string(&rpc::Response::new(request_id, result))
            }
            Ok(Err(error)) => error_line(Some(request_id), error),
            Err(_) => error_line(
                Some(request_id),
                ErrorObject::new(codes::INTERNAL_ERROR, "Koda's host has stopped"),
            ),
        };
        if let Ok(line) = line {
            outbox.push(line);
        }
        // Once the client is subscribed and has the answer.
        if let Some(command) = after {
            let _ = self.handle.commands.send(command).await;
        }
    }

    /// The thread's answer to the join `token`, reached in the order of
    /// its messages: subscribe the client here and answer it with `thread`
    /// as it stands, then what it missed that isn't in the thread (its
    /// token counts, plan and turn's diff, in `replay`), then the requests
    /// still waiting in it. What the
    /// thread sent before this is in `thread`; what it sends after, the
    /// client hears. Codex composes the answer and subscribes in one step
    /// the same way.
    fn joined(
        self: &Arc<Self>,
        token: u64,
        thread: koda_protocol::thread::Thread,
        replay: Vec<String>,
    ) {
        let thread_id = thread.id.clone();
        {
            let mut state = self.lock();
            let Some(joining) = state.joining.remove(&token) else {
                return;
            };
            if let Some(outbox) = state.connections.get(&joining.connection).cloned() {
                state
                    .subscribers
                    .entry(thread_id.clone())
                    .or_default()
                    .insert(joining.connection);
                let described = with_live(
                    serde_json::to_value(&thread).unwrap_or_default(),
                    state.live.get(&thread_id),
                );
                if let Ok(line) = serde_json::to_string(&rpc::Response::new(
                    joining.request,
                    serde_json::json!({ "thread": described }),
                )) {
                    outbox.push(line);
                }
                for line in replay {
                    outbox.push(line);
                }
                for (_, request) in state.pending.get(&thread_id).into_iter().flatten() {
                    outbox.push(request.clone());
                }
                return;
            }
        }
        // The client left while it waited.
        self.unload_if_idle(&thread_id);
    }

    /// Answer request `id` of `thread` no once [`Router::approval_wait`]
    /// has passed, if nobody has: the approval is refused, the question gets
    /// an empty answer, the loop stops.
    fn answer_no_after_wait(self: &Arc<Self>, state: &mut RouterState, thread: &str, id: Value) {
        let router = Arc::clone(self);
        let thread = thread.to_string();
        let key = id.to_string();
        let timer = tokio::spawn(async move {
            tokio::time::sleep(router.approval_wait).await;
            let waiting = router
                .lock()
                .pending
                .get(&thread)
                .is_some_and(|pending| pending.iter().any(|(pending, _)| *pending == id));
            let Ok(request_id) = serde_json::from_value::<RequestId>(id) else {
                return;
            };
            if !waiting {
                return;
            }
            let secs = router.approval_wait.as_secs();
            tracing::info!(
                "koda serve: no client answered {request_id:?} of thread {thread} in {secs}s; \
                 answering no"
            );
            let _ = router
                .handle
                .commands
                .send(HostCommand::Response {
                    id: request_id,
                    result: Err(ErrorObject::new(
                        codes::INTERNAL_ERROR,
                        format!("no client answered within {secs}s (approval_wait_timeout_secs)"),
                    )),
                })
                .await;
        });
        // Stopped when the request is answered, so a day's wait doesn't
        // outlive it ([`Router::deliver`]). The caller holds the lock.
        state.timers.insert(key, timer.abort_handle());
    }

    /// Unsubscribe `connection` from `thread`. `true` if it was subscribed.
    fn unsubscribe(self: &Arc<Self>, connection: u64, thread: &str) -> bool {
        let was = self
            .lock()
            .subscribers
            .get_mut(thread)
            .is_some_and(|ids| ids.remove(&connection));
        if was {
            self.unload_if_idle(thread);
        }
        was
    }

    /// A connection ended: its subscriptions go, its threads stay.
    fn disconnect(self: &Arc<Self>, connection: u64) {
        let left: Vec<String> = {
            let mut state = self.lock();
            state.connections.remove(&connection);
            state
                .subscribers
                .iter_mut()
                .filter_map(|(thread, ids)| ids.remove(&connection).then(|| thread.clone()))
                .collect()
        };
        for thread in left {
            self.unload_if_idle(&thread);
        }
    }

    /// Close `thread` once it has been idle for the unload delay, as Codex
    /// unloads a thread: no subscriber, no running turn, no request waiting
    /// ([`RouterState::idle`]), and, asked of the host when the delay is up,
    /// no background agent or command running and none with news for the
    /// model. Each call starts the wait again, so the delay counts from
    /// the last of these to end, as Codex's counts from the later of a
    /// thread losing its last subscriber and becoming inactive. Background
    /// work found running is Codex's `Busy` eviction: the thread stays,
    /// and is looked at again after another delay; its end usually starts a
    /// turn that tells the model, whose end starts the wait sooner.
    fn unload_if_idle(self: &Arc<Self>, thread: &str) {
        let seen = {
            let mut state = self.lock();
            if !state.idle(thread) {
                return;
            }
            let activity = state.activity.entry(thread.to_string()).or_default();
            *activity += 1;
            *activity
        };
        let router = Arc::clone(self);
        let thread = thread.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(router.unload_delay).await;
            let current = |state: &RouterState| {
                state.activity.get(&thread).copied().unwrap_or_default() == seen
                    && state.idle(&thread)
            };
            if !current(&router.lock()) {
                return;
            }
            // A background agent the user left running, or a command, goes
            // on unseen: closing the thread would stop it mid-run.
            let (reply, busy) = oneshot::channel();
            if router
                .handle
                .commands
                .send(HostCommand::BackgroundWork {
                    thread_id: thread.clone(),
                    reply,
                })
                .await
                .is_err()
            {
                return;
            }
            let busy = busy.await.unwrap_or(false);
            {
                let mut state = router.lock();
                if !current(&state) {
                    return;
                }
                if busy {
                    state.background.insert(thread.clone());
                } else {
                    state.forget(&thread);
                }
            }
            if busy {
                router.unload_if_idle(&thread);
                return;
            }
            tracing::info!("koda serve: closing idle thread {thread}");
            if let Err(e) = router
                .handle
                .request::<methods::ThreadUnsubscribe>(ThreadUnsubscribeParams {
                    thread_id: thread.clone(),
                })
                .await
            {
                tracing::warn!("koda serve: closing thread {thread} failed: {e}");
            }
        });
    }

    fn close_all(&self) {
        for outbox in self.lock().connections.values() {
            outbox.close();
        }
    }

    /// Stop the server: `why` is what [`serve`] returns. A plain stop
    /// outranks making way, whichever is asked for first: the user wants
    /// the server gone, and one that makes way may come back.
    fn request_stop(&self, why: Ended) {
        if why == Ended::Stopped {
            self.plain_stop.store(true, Ordering::Relaxed);
        }
        self.stop_requested.notify_one();
    }

    /// `serve/stop` with `forUpdate`: make way for Koda `version`. Clients
    /// don't hold the server back, since none can go on with a server of
    /// another version; running turns, waiting requests and background
    /// agents and commands do, as Claude Code's supervisor doesn't interrupt
    /// a working thread when it moves threads to an update. With those,
    /// `if_idle` leaves everything as it is and says how many threads are
    /// working, `after_turns` waits for them refusing new turns (for
    /// background work only up to [`Router::update_grace`], as Codex's
    /// daemon drains within its grace), and neither stops them. Returns the
    /// answer and whether to stop now.
    async fn make_way(
        self: &Arc<Self>,
        version: &str,
        if_idle: bool,
        after_turns: bool,
    ) -> (koda_protocol::serve::ServeStopResponse, bool) {
        use koda_protocol::serve::ServeStopResponse;
        // Only the host knows what runs in the background; asked first, so
        // the count below is as of now.
        self.ask_about_background().await;
        let mut state = self.lock();
        let working = working(&state);
        let waiting = |working: u32| {
            Some(format!(
                "{working} thread(s) are working: a turn running, a request waiting, or \
                 background agents or commands running"
            ))
        };
        // Already waiting for them, at another client's word.
        if state.update.is_some() && working > 0 {
            let answer = ServeStopResponse {
                stopped: false,
                reason: waiting(working),
                working,
                draining: true,
                ..Default::default()
            };
            return (answer, false);
        }
        if working > 0 && if_idle {
            let answer = ServeStopResponse {
                stopped: false,
                reason: waiting(working),
                working,
                ..Default::default()
            };
            return (answer, false);
        }
        let draining = working > 0 && after_turns;
        self.announce(&state, version, if draining { working } else { 0 });
        if draining {
            tracing::info!(
                "koda serve: making way for Koda {version} once {working} thread(s) finish"
            );
            state.update = Some(version.to_string());
            drop(state);
            self.watch_drain();
            let answer = ServeStopResponse {
                stopped: false,
                reason: waiting(working),
                working,
                draining: true,
                ..Default::default()
            };
            return (answer, false);
        }
        tracing::info!("koda serve: making way for Koda {version}");
        let answer = ServeStopResponse {
            stopped: true,
            working,
            ..Default::default()
        };
        (answer, true)
    }

    /// Ask the host, for every open thread, whether background agents or
    /// commands run in it or one's end is still to be told to the model
    /// (`HostCommand::BackgroundWork`, as the unload delay asks), and
    /// remember the answer in [`RouterState::background`].
    async fn ask_about_background(&self) {
        let open: Vec<String> = self.lock().open.iter().cloned().collect();
        for thread in open {
            let (reply, busy) = oneshot::channel();
            let asked = HostCommand::BackgroundWork {
                thread_id: thread.clone(),
                reply,
            };
            if self.handle.commands.send(asked).await.is_err() {
                return;
            }
            let busy = busy.await.unwrap_or(false);
            let mut state = self.lock();
            if busy && state.open.contains(&thread) {
                state.background.insert(thread);
            } else {
                state.background.remove(&thread);
            }
        }
    }

    /// While the server makes way for a newer Koda, ask the host about
    /// background work every [`BACKGROUND_POLL`] and stop once nothing is
    /// working; once [`Router::update_grace`] has passed, background work
    /// no longer counts, and the server stops as soon as running turns and
    /// waiting requests have ended ([`Router::deliver`] sees to those).
    /// Background agents cut off then go on in the new server.
    ///
    /// Nothing working is seen twice in a row before it stops: when an
    /// agent finishes, the turn that tells the model takes its notice
    /// before the router has read that turn's start, so one answer of "no
    /// background work" can come while a turn is about to be seen running.
    fn watch_drain(self: &Arc<Self>) {
        let router = Arc::clone(self);
        tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + router.update_grace;
            let mut clear_before = false;
            loop {
                let next = (tokio::time::Instant::now() + BACKGROUND_POLL).min(deadline);
                tokio::time::sleep_until(next).await;
                if *router.stopping.borrow() {
                    return;
                }
                if tokio::time::Instant::now() >= deadline {
                    let mut state = router.lock();
                    state.grace_over = true;
                    let background = state.background.len();
                    if background > 0 {
                        tracing::info!(
                            "koda serve: {background} thread(s) still have background work \
                             after {}s; it goes on in the new server",
                            router.update_grace.as_secs()
                        );
                    }
                    if working(&state) == 0 {
                        router.request_stop(Ended::ForUpdate);
                    }
                    return;
                }
                router.ask_about_background().await;
                let clear = working(&router.lock()) == 0;
                if clear && clear_before {
                    router.request_stop(Ended::ForUpdate);
                    return;
                }
                clear_before = clear;
            }
        });
    }

    /// Send every client `notice`.
    fn tell_all(&self, notice: koda_protocol::ServerNotification) {
        if let Ok(line) = crate::events::Outgoing::Notification(notice).to_json() {
            for outbox in self.lock().connections.values() {
                outbox.push(line.clone());
            }
        }
    }

    /// Tell every client the server is making way for `version`.
    fn announce(&self, state: &RouterState, version: &str, working: u32) {
        let notice = crate::events::Outgoing::Notification(
            koda_protocol::ServerNotification::ServeUpdating(
                koda_protocol::serve::ServeUpdatingNotification {
                    version: version.to_string(),
                    working,
                },
            ),
        );
        let Ok(line) = notice.to_json() else {
            return;
        };
        for outbox in state.connections.values() {
            outbox.push(line.clone());
        }
    }
}

/// The work that answers one of a connection's own requests.
type ExecWork =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, ErrorObject>> + Send>>;

/// A request that is this connection's own (`method` and its `params`):
/// `command/exec` and its follow-ups, run on its processes (`execs`), and
/// `fs/watch` and `fs/unwatch`, on its watches (`watches`), what they send
/// going out through `outbox`; or one about speech recognition (`recognition`), the
/// server's, whose dictations are `connection`'s; as the work that answers it, or `None`
/// for any other method.
fn connection_request(
    method: &str,
    params: Option<Value>,
    execs: &Arc<crate::command_exec::CommandExecs>,
    watches: &Arc<crate::fs_watch::FsWatches>,
    recognition: &Arc<crate::dictation::Recognition>,
    connection: u64,
    outbox: &Arc<Outbox>,
) -> Option<ExecWork> {
    fn parse<T: serde::de::DeserializeOwned>(
        method: &str,
        params: Option<Value>,
    ) -> Result<T, ErrorObject> {
        serde_json::from_value(params.unwrap_or(Value::Null))
            .map_err(|e| ErrorObject::new(codes::INVALID_PARAMS, format!("{method}: {e}")))
    }
    fn answer<T: serde::Serialize>(result: Result<T, ErrorObject>) -> Result<Value, ErrorObject> {
        result.and_then(|r| {
            serde_json::to_value(r)
                .map_err(|e| ErrorObject::new(codes::INTERNAL_ERROR, e.to_string()))
        })
    }
    let execs = Arc::clone(execs);
    let method = method.to_string();
    Some(match method.as_str() {
        m if m == methods::CommandExec::NAME => {
            let outbox = Arc::clone(outbox);
            let send: crate::command_exec::Send = Arc::new(move |line| outbox.push(line));
            // Started here, before the next request is read, so a write or
            // resize that follows finds the process (Codex registers it
            // before the request's work goes on); only the wait for its
            // exit runs in the background.
            match parse(&method, params).and_then(|params| execs.start(params, send)) {
                Ok(running) => Box::pin(async move { answer(running.finish().await) }),
                Err(e) => Box::pin(async move { Err(e) }),
            }
        }
        // Typing and resizes join the process's queue here, in the order
        // they were sent, as Codex runs one process's requests in order;
        // only their answers wait in the background.
        m if m == methods::CommandExecWrite::NAME => {
            match parse(&method, params).and_then(|params| execs.write(params)) {
                Ok(queued) => Box::pin(async move { answer(queued.answer().await) }),
                Err(e) => Box::pin(async move { Err(e) }),
            }
        }
        m if m == methods::CommandExecResize::NAME => {
            match parse(&method, params).and_then(|params| execs.resize(params)) {
                Ok(queued) => Box::pin(async move { answer(queued.answer().await) }),
                Err(e) => Box::pin(async move { Err(e) }),
            }
        }
        m if m == methods::CommandExecTerminate::NAME => {
            let stopped = answer(parse(&method, params).and_then(|params| execs.terminate(params)));
            Box::pin(async move { stopped })
        }
        // Watched and unwatched here, in the order sent, so an unwatch and
        // a watch of the same id that follow each other don't race.
        m if m == methods::FsWatch::NAME => {
            let outbox = Arc::clone(outbox);
            let send: crate::command_exec::Send = Arc::new(move |line| outbox.push(line));
            let watched =
                answer(parse(&method, params).and_then(|params| watches.watch(params, send)));
            Box::pin(async move { watched })
        }
        m if m == methods::FsUnwatch::NAME => match parse(&method, params) {
            Ok(params) => {
                let unwatched = watches.unwatch(params);
                Box::pin(async move { answer(unwatched.await) })
            }
            Err(e) => Box::pin(async move { Err(e) }),
        },
        m if m == methods::DictationStart::NAME => {
            let recognition = Arc::clone(recognition);
            let outbox = Arc::clone(outbox);
            let send: crate::dictation::Send = Arc::new(move |notice| {
                if let Ok(line) = crate::events::Outgoing::Notification(notice).to_json() {
                    outbox.push(line);
                }
            });
            // Begun here, before anything else of this client's: one that has left by the
            // time it is answered has ended it then.
            let begun = parse(&method, params)
                .and_then(|params| Ok((recognition.begin(connection, send)?, params)));
            Box::pin(async move {
                let (id, params) = begun?;
                answer(recognition.named(id, params).await)
            })
        }
        // Passed on here, in the order they were sent.
        m if m == methods::DictationAppendAudio::NAME => {
            let heard = parse(&method, params).and_then(|params: DictationAppendAudioParams| {
                let speech = recognition.speech()?;
                speech.hear(connection, &params.dictation_id, &params.audio)
            });
            let heard = answer(heard.map(|()| DictationEmptyResponse {}));
            Box::pin(async move { heard })
        }
        m if m == methods::DictationFinish::NAME => {
            let finished = parse(&method, params).and_then(|params: DictationFinishParams| {
                recognition
                    .speech()?
                    .finish(connection, &params.dictation_id)
            });
            let finished = answer(finished.map(|()| DictationEmptyResponse {}));
            Box::pin(async move { finished })
        }
        m if m == methods::DictationCancel::NAME => {
            let cancelled = parse(&method, params).and_then(|params: DictationCancelParams| {
                recognition
                    .speech()?
                    .cancel(connection, &params.dictation_id)
            });
            let cancelled = answer(cancelled.map(|()| DictationEmptyResponse {}));
            Box::pin(async move { cancelled })
        }
        m if m == methods::DictationRead::NAME => {
            let recognition = Arc::clone(recognition);
            Box::pin(async move { answer(Ok(recognition.read())) })
        }
        m if m == methods::DictationModelDownload::NAME => {
            let recognition = Arc::clone(recognition);
            Box::pin(async move { answer(recognition.download().await) })
        }
        m if m == methods::DictationModelCancel::NAME => {
            let recognition = Arc::clone(recognition);
            Box::pin(async move { answer(Ok(recognition.cancel().await)) })
        }
        _ => return None,
    })
}

/// Serve one client until it hangs up or its socket breaks.
async fn connection(id: u64, stream: UnixStream, router: Arc<Router>, initialized: Value) {
    let (input, output) = stream.into_split();
    let outbox = Arc::new(Outbox::bounded(SLOW_CLIENT_LIMIT));
    let writer = tokio::spawn(write_lines(Arc::clone(&outbox), output));
    let mut conn = Connection {
        id,
        // The processes this connection started with `command/exec`, as Codex
        // scopes them to the connection: they stop when it closes.
        execs: Arc::new(crate::command_exec::CommandExecs::with_config_file(
            router.config_file.clone(),
        )),
        // Its `fs/watch` watches, as Codex scopes them to the connection.
        watches: Arc::new(crate::fs_watch::FsWatches::default()),
        router,
        outbox,
        answering: tokio::task::JoinSet::new(),
        ready: false,
        initialized,
    };
    let mut lines = BufReader::new(input);
    let mut line = Vec::new();
    let mut stopping = conn.router.stopping.subscribe();
    let mut too_long = false;
    loop {
        line.clear();
        let read = tokio::select! {
            read = read_message(&mut lines, &mut line) => read,
            () = conn.outbox.broken.notified() => break,
            _ = stopping.wait_for(|stop| *stop) => break,
        };
        match read {
            Ok(Read::End) => break,
            Ok(Read::Line) => {}
            Ok(Read::TooLong) => {
                tracing::warn!("koda serve: a client sent a message over the limit; closing it");
                conn.outbox.push(too_long_line());
                too_long = true;
                break;
            }
            Err(e) => {
                tracing::debug!("koda serve: reading a client failed: {e}");
                break;
            }
        }
        let text = line.strip_suffix(b"\n").unwrap_or(&line);
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        if text.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let message = match parse(text) {
            Ok(message) => message,
            Err(error) => {
                conn.outbox.push(error);
                continue;
            }
        };
        if conn.message(message).await.is_break() {
            break;
        }
        while conn.answering.try_join_next().is_some() {}
    }
    if conn.finish(writer).await && too_long {
        discard_after_refusal(&mut lines, line, &mut stopping).await;
    }
}

/// One client's connection: what it needs to answer the messages it sends.
struct Connection {
    id: u64,
    router: Arc<Router>,
    outbox: Arc<Outbox>,
    execs: Arc<crate::command_exec::CommandExecs>,
    watches: Arc<crate::fs_watch::FsWatches>,
    /// The tasks answering its requests.
    answering: tokio::task::JoinSet<()>,
    /// Whether it has sent `initialize`.
    ready: bool,
    /// What `initialize` is answered with.
    initialized: Value,
}

/// The error answer to a request refused as invalid.
fn refuse(request_id: &RequestId, message: &str) -> String {
    error_line(
        Some(request_id.clone()),
        ErrorObject::new(codes::INVALID_REQUEST, message),
    )
    .unwrap_or_default()
}

impl Connection {
    /// Handle one message the client sent. `Break` ends the connection.
    async fn message(&mut self, message: Message) -> ControlFlow<()> {
        match message {
            Message::Request(request) => return self.request(request).await,
            Message::Response(response) => {
                let _ = self
                    .router
                    .handle
                    .commands
                    .send(HostCommand::Response {
                        id: response.id,
                        result: Ok(response.result),
                    })
                    .await;
            }
            Message::Error(ErrorResponse {
                id: Some(id),
                error,
                ..
            }) => {
                let _ = self
                    .router
                    .handle
                    .commands
                    .send(HostCommand::Response {
                        id,
                        result: Err(error),
                    })
                    .await;
            }
            Message::Error(ErrorResponse { id: None, .. }) | Message::Notification(_) => {}
        }
        ControlFlow::Continue(())
    }

    /// Answer one request, or hand it to the host. `Break` ends the connection.
    async fn request(&mut self, request: rpc::Request) -> ControlFlow<()> {
        let method = request.method.clone();
        let request_id = request.id.clone();
        if method == methods::Initialize::NAME {
            self.initialize(request);
            return ControlFlow::Continue(());
        }
        if !self.ready {
            self.outbox.push(refuse(&request_id, "Not initialized"));
            return ControlFlow::Continue(());
        }
        if let Some(error) = self.outbox.refuses(&method) {
            self.outbox
                .push(error_line(Some(request_id), error).unwrap_or_default());
            return ControlFlow::Continue(());
        }
        if method == methods::ServeStop::NAME {
            self.serve_stop(&request).await;
            return ControlFlow::Continue(());
        }
        if let Some(work) = connection_request(
            &method,
            request.params.clone(),
            &self.execs,
            &self.watches,
            &self.router.recognition,
            self.id,
            &self.outbox,
        ) {
            self.spawn_work(work, request_id);
            return ControlFlow::Continue(());
        }
        // Making way for a newer Koda: no new turns.
        if starts_a_turn(&request) && self.router.lock().update.is_some() {
            self.outbox
                .push(error_line(Some(request_id), draining_error()).unwrap_or_default());
            return ControlFlow::Continue(());
        }
        if method == methods::ThreadUnsubscribe::NAME {
            self.unsubscribe(&request);
            return ControlFlow::Continue(());
        }
        // Resuming a thread the host already has open attaches to
        // it, with the requests still waiting in it sent after the
        // answer, as Codex replays them to a client that resumes.
        let resuming = (method == methods::ThreadResume::NAME)
            .then(|| {
                request.params.as_ref()?["threadId"]
                    .as_str()
                    .map(str::to_string)
            })
            .flatten();
        if let Some(thread) = resuming {
            // First, since it stops as the thread becomes one to join.
            if self.router.lock().reopening.contains(&thread) {
                self.outbox
                    .push(error_line(Some(request_id), reopening_error()).unwrap_or_default());
                return ControlFlow::Continue(());
            }
            if let Some(token) = self.router.begin_join(self.id, &thread, request_id.clone()) {
                return self.join(thread, token, request).await;
            }
        }
        self.forward(request).await
    }

    /// Answer `initialize`, and admit the connection.
    fn initialize(&mut self, request: rpc::Request) {
        if self.ready {
            self.outbox.push(refuse(&request.id, "Already initialized"));
            return;
        }
        self.ready = true;
        self.outbox.take_capabilities(request.params.as_ref());
        let answer =
            serde_json::to_string(&rpc::Response::new(request.id, self.initialized.clone()))
                .unwrap_or_default();
        self.router.admit(self.id, &self.outbox, answer);
    }

    /// Answer `serve/stop`, and stop the server if it says so.
    async fn serve_stop(&self, request: &rpc::Request) {
        let router = &self.router;
        // Each field read on its own, so a field a later Koda
        // adds can't turn the request into a plain stop.
        let params = request.params.as_ref();
        let flag = |name: &str| params.and_then(|p| p[name].as_bool()).unwrap_or(false);
        let if_idle = flag("ifIdle");
        let for_update = params
            .and_then(|p| p["forUpdate"].as_str())
            .map(str::to_string);
        let updating = for_update.is_some();
        let (mut result, stop) = match for_update {
            Some(version) => router.make_way(&version, if_idle, flag("afterTurns")).await,
            None => {
                let busy = if if_idle {
                    router.busy_reason(Some(self.id))
                } else {
                    None
                };
                let stop = busy.is_none();
                let result = koda_protocol::serve::ServeStopResponse {
                    stopped: stop,
                    reason: busy,
                    ..Default::default()
                };
                (result, stop)
            }
        };
        result.restarts = updating && router.managed;
        self.outbox.push(
            serde_json::to_string(&rpc::Response::new(
                request.id.clone(),
                serde_json::to_value(result).unwrap_or_default(),
            ))
            .unwrap_or_default(),
        );
        if stop {
            router.request_stop(if updating {
                Ended::ForUpdate
            } else {
                Ended::Stopped
            });
        }
    }

    /// Answer, in a task, a request the connection itself does the work of.
    fn spawn_work(&mut self, work: ExecWork, request_id: RequestId) {
        let outbox = Arc::clone(&self.outbox);
        self.answering.spawn(async move {
            let line = match work.await {
                Ok(result) => serde_json::to_string(&rpc::Response::new(request_id, result))
                    .unwrap_or_default(),
                Err(error) => error_line(Some(request_id), error).unwrap_or_default(),
            };
            outbox.push(line);
        });
    }

    /// Answer `thread/unsubscribe`.
    fn unsubscribe(&self, request: &rpc::Request) {
        let thread = request
            .params
            .as_ref()
            .and_then(|p| p["threadId"].as_str())
            .unwrap_or_default()
            .to_string();
        let status = if self.router.unsubscribe(self.id, &thread) {
            ThreadUnsubscribeStatus::Unsubscribed
        } else {
            ThreadUnsubscribeStatus::NotLoaded
        };
        let result = serde_json::json!({ "status": status });
        self.outbox.push(
            serde_json::to_string(&rpc::Response::new(request.id.clone(), result))
                .unwrap_or_default(),
        );
    }

    /// Attach to a thread the host already has open. One it has closed by itself
    /// since, as after an archive it had to refuse, or a thread that failed, is
    /// opened again. `Break` if the host has stopped.
    async fn join(&mut self, thread: String, token: u64, request: rpc::Request) -> ControlFlow<()> {
        // The thread answers on its own message queue, at the
        // point this client joins it ([`Router::joined`]).
        let Some(answer) = self.router.ask_to_join(&thread, token).await else {
            return ControlFlow::Break(());
        };
        let outbox = Arc::clone(&self.outbox);
        let router = Arc::clone(&self.router);
        let id = self.id;
        self.answering.spawn(async move {
            if matches!(answer.await, Ok(Ok(()))) {
                return;
            }
            router.lock().joining.remove(&token);
            let mut joining = None;
            let _opening = OpenedAgain::new(&router, &thread);
            // Another client may open it meanwhile, and it may close again.
            for last in [false, false, true] {
                if let Some((token, answer)) = joining.take() {
                    if matches!(answer.await, Ok(Ok(()))) {
                        return;
                    }
                    router.lock().joining.remove(&token);
                }
                let Some(answer) = router.ask(request.clone(), outbox.client()).await else {
                    break;
                };
                let answer = answer.await;
                let opened_since = matches!(
                    &answer,
                    Ok(Err(error)) if error.message.ends_with(crate::host::ALREADY_OPEN)
                );
                if !opened_since {
                    router.answer(id, &outbox, &request, answer).await;
                    return;
                }
                if !last && let Some(token) = router.begin_join(id, &thread, request.id.clone()) {
                    joining = router.ask_to_join(&thread, token).await.map(|a| (token, a));
                }
            }
            let error = ErrorObject::new(
                codes::INVALID_REQUEST,
                format!("thread {thread} is opening and closing; try again"),
            );
            router.unload_if_idle(&thread);
            if let Ok(line) = error_line(Some(request.id), error) {
                outbox.push(line);
            }
        });
        ControlFlow::Continue(())
    }

    /// Hand a request to the host, and answer it as the host does. `Break`
    /// if the host has stopped.
    async fn forward(&mut self, request: rpc::Request) -> ControlFlow<()> {
        let asked = self.router.ask(request.clone(), self.outbox.client()).await;
        let Some(answer) = asked else {
            return ControlFlow::Break(());
        };
        let outbox = Arc::clone(&self.outbox);
        let router = Arc::clone(&self.router);
        let id = self.id;
        self.answering.spawn(async move {
            router.answer(id, &outbox, &request, answer.await).await;
        });
        ControlFlow::Continue(())
    }

    /// Close the connection down once the client is gone. False if its
    /// socket was abandoned unwritten, as it had stopped reading.
    async fn finish(&mut self, writer: tokio::task::JoinHandle<()>) -> bool {
        self.execs.stop_all();
        self.watches.stop_all();
        self.router.recognition.leave(self.id);
        self.router.disconnect(self.id);
        if self.outbox.overflowed() {
            // Its socket may be full and never read again: don't wait on it.
            tracing::warn!(
                "koda serve: a client stopped reading ({SLOW_CLIENT_LIMIT} messages waiting); \
                 closing it"
            );
            // Its requests still finish: a thread one of them opens has to
            // reach the router, or the host would hold it with nobody able to
            // open it again.
            self.answering.detach_all();
            writer.abort();
            return false;
        }
        let answering = &mut self.answering;
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            while answering.join_next().await.is_some() {}
        })
        .await;
        // As above, for a request that takes longer than the wait.
        self.answering.detach_all();
        self.outbox.close();
        let _ = writer.await;
        true
    }
}

/// After a client was refused for a message over the limit, read what it
/// still sends until it closes.
async fn discard_after_refusal(
    lines: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    line: Vec<u8>,
    stopping: &mut tokio::sync::watch::Receiver<bool>,
) {
    // The error is written and the server's end of the socket shut, so
    // the client reads the error and then the end. Go on reading what it
    // still sends until it closes its own end: on Linux, closing a Unix
    // socket with unread input resets the connection, and a client still
    // writing would get the reset in place of the end. Codex has no such
    // step: its WebSocket transport drops a connection that sends too
    // large a message, with no error to deliver.
    drop(line);
    tokio::select! {
        read = discard_until_closed(lines, DISCARD_WAIT, DISCARD_BYTES) => {
            if !matches!(read, Discarded::Closed) {
                tracing::warn!(
                    "koda serve: a client refused for a message over the limit kept the \
                     connection ({read:?}); closing it"
                );
            }
        }
        _ = stopping.wait_for(|stop| *stop) => {}
    }
}

/// How [`discard_until_closed`] ended.
#[derive(Debug, PartialEq, Eq)]
enum Discarded {
    /// The other end closed.
    Closed,
    /// It sent more than `most` bytes.
    TooMuch,
    /// It hadn't closed after `wait`.
    TimedOut,
}

/// Read `input` and drop what comes until the other end closes, for at
/// most `wait` and `most` bytes.
async fn discard_until_closed<R: tokio::io::AsyncRead + Unpin>(
    input: &mut R,
    wait: Duration,
    most: u64,
) -> Discarded {
    use tokio::io::AsyncReadExt;
    let mut limited = input.take(most.saturating_add(1));
    let mut dropped = tokio::io::sink();
    let reading = tokio::io::copy(&mut limited, &mut dropped);
    match tokio::time::timeout(wait, reading).await {
        Ok(Ok(read)) if read > most => Discarded::TooMuch,
        // A read that fails is the other end gone, as a close is.
        Ok(_) => Discarded::Closed,
        Err(_) => Discarded::TimedOut,
    }
}

/// Pass on what the server sent: an answer to the request waiting for it,
/// or a request or notification of its own to the events.
fn route_incoming(
    message: Message,
    waiting: &mut HashMap<RequestId, oneshot::Sender<crate::host::Answer>>,
    events: &tokio::sync::mpsc::UnboundedSender<crate::events::Outgoing>,
) {
    match message {
        Message::Response(response) => {
            if let Some(reply) = waiting.remove(&response.id) {
                let _ = reply.send(Ok(response.result));
            }
        }
        Message::Error(ErrorResponse {
            id: Some(id),
            error,
            ..
        }) => {
            if let Some(reply) = waiting.remove(&id) {
                let _ = reply.send(Err(error));
            }
        }
        Message::Error(ErrorResponse {
            id: None, error, ..
        }) => {
            tracing::warn!("koda serve refused a line: {error}");
        }
        Message::Request(request) => match koda_protocol::ServerRequest::try_from(request) {
            Ok(request) => {
                let _ = events.send(crate::events::Outgoing::Request(request));
            }
            Err(e) => tracing::warn!("koda serve sent a request Koda doesn't know: {e}"),
        },
        Message::Notification(notification) => {
            match koda_protocol::ServerNotification::try_from(notification) {
                Ok(notification) => {
                    let _ = events.send(crate::events::Outgoing::Notification(notification));
                }
                Err(e) => tracing::debug!("koda serve sent a notification Koda doesn't know: {e}"),
            }
        }
    }
}

/// Connect to the shared server at `socket` as a client: the same parts
/// [`crate::in_process::launch`] gives for a host in this process, so a
/// client works either way. Requests go out as JSON-RPC lines, each answered
/// on its own; the server's notifications and requests arrive on `events`.
/// Stopping it ([`RequestHandle::shutdown`]) only hangs up: the threads
/// stay on the server, as a thread outlives its client.
pub async fn connect(socket: &Path) -> Result<crate::in_process::Launched, RequestError> {
    let stream = UnixStream::connect(socket)
        .await
        .map_err(|e| RequestError::Connect(format!("{}: {e}", socket.display())))?;
    let (input, mut output) = stream.into_split();
    let (commands, mut incoming) = tokio::sync::mpsc::channel::<HostCommand>(64);
    let (events, received) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        let mut waiting: HashMap<RequestId, oneshot::Sender<crate::host::Answer>> = HashMap::new();
        let mut lines = BufReader::new(input);
        // A line from the server as it arrives. Kept while a request is
        // sent: `read_message` leaves what it has read of a line here when
        // the other branch goes first, and the next pass reads the rest.
        let mut line = Vec::new();
        loop {
            tokio::select! {
                command = incoming.recv() => {
                    let out = match command {
                        Some(HostCommand::Request { request, reply, .. }) => {
                            waiting.insert(request.id.clone(), reply);
                            serde_json::to_string(&request)
                        }
                        Some(HostCommand::Response { id, result: Ok(result) }) => {
                            serde_json::to_string(&rpc::Response::new(id, result))
                        }
                        Some(HostCommand::Response { id, result: Err(error) }) => {
                            error_line(Some(id), error)
                        }
                        #[cfg(test)]
                        Some(HostCommand::PanicThread { .. }) => continue,
                        Some(HostCommand::Shutdown { done }) => {
                            let _ = output.shutdown().await;
                            let _ = done.send(());
                            break;
                        }
                        // Only the server's own router asks these, of its host.
                        Some(HostCommand::BackgroundWork { reply, .. }) => {
                            let _ = reply.send(false);
                            continue;
                        }
                        Some(HostCommand::Interrupted { reply }) => {
                            let _ = reply.send(Vec::new());
                            continue;
                        }
                        // The server's own transport tells its host.
                        Some(HostCommand::Resumed { .. }) => continue,
                        // Only the server's own router joins a thread.
                        Some(HostCommand::Join { reply, .. }) => {
                            let _ = reply.send(Err(ErrorObject::new(
                                codes::INVALID_REQUEST,
                                "a client joins a thread with thread/resume",
                            )));
                            continue;
                        }
                        None => break,
                    };
                    let Ok(out) = out else { continue };
                    if output.write_all(format!("{out}\n").as_bytes()).await.is_err() {
                        break;
                    }
                }
                read = read_message(&mut lines, &mut line) => {
                    match read {
                        Ok(Read::End | Read::TooLong) | Err(_) => break,
                        Ok(Read::Line) => {}
                    }
                    let line = std::mem::take(&mut line);
                    let text = line.strip_suffix(b"\n").unwrap_or(&line);
                    let Ok(message) = parse(text) else {
                        tracing::warn!("koda serve sent a line that isn't JSON-RPC");
                        continue;
                    };
                    route_incoming(message, &mut waiting, &events);
                }
            }
        }
        // Requests still waiting see the connection closed.
        drop(waiting);
    });
    Ok(crate::in_process::Launched {
        requests: RequestHandle {
            commands,
            next_id: Arc::new(std::sync::atomic::AtomicI64::new(1)),
        },
        host: task,
        events: received,
        db: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `thread_unload_delay_secs`: Codex's default minute when unset, the
    /// value when it fits the clock, refused when it doesn't, as Codex
    /// refuses the config.
    #[test]
    fn the_unload_delay_comes_from_the_setting() {
        assert_eq!(unload_delay(None).unwrap(), UNLOAD_DELAY);
        assert_eq!(unload_delay(Some(0)).unwrap(), Duration::ZERO);
        assert_eq!(
            unload_delay(Some(86_400)).unwrap(),
            Duration::from_secs(86_400)
        );
        let refused = unload_delay(Some(u64::MAX)).unwrap_err();
        assert!(matches!(refused, ServeError::Config(_)));
        assert!(refused.to_string().contains("too large"), "{refused}");
    }

    /// `shutdown_grace_secs`: Codex's default minute when unset, 0 to 300
    /// as Codex's `shutdownGraceSeconds` takes, and refused past that with
    /// what it must be.
    #[test]
    fn the_update_grace_comes_from_the_setting() {
        assert_eq!(update_grace(None).unwrap(), UPDATE_GRACE);
        assert_eq!(update_grace(Some(0)).unwrap(), Duration::ZERO);
        assert_eq!(update_grace(Some(300)).unwrap(), Duration::from_secs(300));
        let refused = update_grace(Some(301)).unwrap_err().to_string();
        assert_eq!(
            refused,
            "shutdown_grace_secs = 301 is out of range: it must be between 0 and 300 seconds"
        );
    }

    #[test]
    fn the_open_file_target_is_codex_s() {
        // macOS's default soft limit, with room under the hard limit.
        assert_eq!(open_file_target(256, libc::RLIM_INFINITY), 4096);
        // Never above the hard limit.
        assert_eq!(open_file_target(256, 1024), 1024);
        // Never lower than what the process already has.
        assert_eq!(open_file_target(65_536, libc::RLIM_INFINITY), 65_536);
    }

    /// A client that sends while a line from the server is still arriving
    /// keeps what has arrived of it: the line is whole when the rest comes.
    /// Clearing it on every pass of the loop dropped such a line, so a large
    /// answer or notification could be lost while the TUI sent a request.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_line_arriving_while_the_client_sends_is_kept() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        const ROUNDS: usize = 20;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (halfway_tx, mut halfway) = tokio::sync::mpsc::unbounded_channel::<()>();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut read = BufReader::new(read);
            for round in 0..ROUNDS {
                let line = serde_json::json!({
                    "jsonrpc": "2.0",
                    "method": "warning",
                    "params": {"message": format!("round {round} {}", "x".repeat(4096))},
                })
                .to_string();
                let (first, rest) = line.split_at(line.len() / 2);
                write.write_all(first.as_bytes()).await.unwrap();
                write.flush().await.unwrap();
                halfway_tx.send(()).unwrap();
                // The client's request, sent while half the line is in.
                let mut request = String::new();
                read.read_line(&mut request).await.unwrap();
                write
                    .write_all(format!("{rest}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });

        let mut launched = connect(&path).await.unwrap();
        for round in 0..ROUNDS {
            halfway.recv().await.unwrap();
            let (reply, _answer) = oneshot::channel();
            launched
                .requests
                .commands
                .send(HostCommand::Request {
                    request: rpc::Request::new(
                        RequestId::Integer(round as i64),
                        "state/read",
                        None,
                    ),
                    reply,
                    client: None,
                })
                .await
                .unwrap();
            // Long enough for a busy machine.
            let heard = tokio::time::timeout(Duration::from_secs(30), launched.events.recv())
                .await
                .expect("the line arrived")
                .expect("the connection is open");
            let crate::events::Outgoing::Notification(koda_protocol::ServerNotification::Warning(
                warning,
            )) = heard
            else {
                panic!("not the warning: {heard:?}");
            };
            assert!(
                warning.message.starts_with(&format!("round {round} ")),
                "{}",
                &warning.message[..20]
            );
        }
        server.await.unwrap();
    }

    /// A thread archived or deleted is closed: what its last moments
    /// still send (a turn slow to stop, a request withdrawn as a
    /// background agent goes) isn't kept for the next client, as a new
    /// thread's first messages are, and a request among it starts no wait
    /// for an answer. Unarchived, it is a thread a client may come for
    /// again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn what_a_closed_thread_still_sends_is_not_kept() {
        let router = router();
        let told = |method: &str| {
            serde_json::json!({"jsonrpc": "2.0", "method": method, "params": {"threadId": "s"}})
                .to_string()
        };
        let asked = serde_json::json!({
            "jsonrpc": "2.0", "id": 7, "method": "item/toolCall/requestApproval",
            "params": {"threadId": "s"},
        })
        .to_string();
        let kept = |router: &Router| router.lock().held.get("s").map_or(0, Vec::len);

        // A thread with no client yet: what it says waits for one.
        router.deliver(told("turn/started"));
        assert_eq!(kept(&router), 1);

        for closing in ["thread/archived", "thread/deleted"] {
            router.deliver(told(closing));
            router.deliver(told("turn/completed"));
            router.deliver(asked.clone());
            let state = router.lock();
            assert!(!state.held.contains_key("s"), "{closing}");
            assert!(state.pending.is_empty(), "{closing}");
            assert!(state.timers.is_empty(), "{closing}");
            assert!(!state.running.contains("s"), "{closing}");
            drop(state);
            if closing == "thread/archived" {
                router.deliver(told("thread/unarchived"));
                router.deliver(told("turn/started"));
                assert_eq!(kept(&router), 1, "unarchived, it is kept again");
            }
        }
    }

    /// A sub-agent's thread sends its turn to its parent's clients, as
    /// Codex subscribes a parent's connections to a new child thread: with
    /// none yet, it waits with the parent's messages. It isn't a thread of
    /// its own here (no running turn to keep the server up), and a closed
    /// parent takes its children with it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_sub_agents_thread_goes_to_its_parents_clients() {
        let router = router();
        let told = |method: &str, thread: &str| {
            serde_json::json!({"jsonrpc": "2.0", "method": method, "params": {"threadId": thread}})
                .to_string()
        };
        router.child_thread("child".into(), "parent".into());
        router.deliver(told("turn/started", "child"));
        router.deliver(told("item/started", "child"));
        {
            let state = router.lock();
            assert_eq!(state.held.get("parent").map_or(0, Vec::len), 2);
            assert!(!state.held.contains_key("child"));
            assert!(!state.running.contains("child") && !state.running.contains("parent"));
        }
        router.deliver(told("thread/deleted", "parent"));
        router.deliver(told("turn/completed", "child"));
        let state = router.lock();
        assert!(state.parents.is_empty());
        assert!(!state.held.contains_key("parent"));
    }

    fn router() -> Arc<Router> {
        router_unloading_after(Duration::from_secs(60)).0
    }

    /// A router that unloads after `unload_delay`, and what it asks its
    /// host.
    fn router_unloading_after(
        unload_delay: Duration,
    ) -> (Arc<Router>, tokio::sync::mpsc::Receiver<HostCommand>) {
        let (commands, host) = tokio::sync::mpsc::channel(8);
        let router = Arc::new(Router {
            state: Mutex::default(),
            handle: RequestHandle {
                commands,
                next_id: Arc::default(),
            },
            // Not there: these tests run no commands.
            config_file: koda_config::ConfigFile::new("/no/such/config.toml"),
            recognition: Arc::new(crate::dictation::Recognition::new(
                Path::new("/no/such"),
                None,
                Box::new(|_| {}),
            )),
            unload_delay,
            approval_wait: Duration::from_secs(60),
            update_grace: UPDATE_GRACE,
            managed: false,
            stopping: tokio::sync::watch::Sender::new(false),
            stop_requested: tokio::sync::Notify::new(),
            jobs: Default::default(),
            plain_stop: AtomicBool::new(false),
            at_the_lock: std::sync::atomic::AtomicUsize::new(0),
        });
        (router, host)
    }

    /// A thread with no client stays open while a request of its waits
    /// for an answer, as Codex counts a thread waiting on an approval or a
    /// question as active; once it is answered, the unload delay starts
    /// and the host is asked about background work before it closes. A
    /// thread the host says has background work running stays, and is
    /// asked about again after another delay.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_waiting_request_or_background_work_keeps_a_thread_open() {
        let (router, mut host) = router_unloading_after(Duration::from_millis(50));
        router.lock().open.insert("s".to_string());
        router.deliver(
            serde_json::json!({"jsonrpc": "2.0", "id": 7, "method": "item/toolCall/requestApproval",
                "params": {"threadId": "s"}})
            .to_string(),
        );
        router.unload_if_idle("s");
        let quiet = tokio::time::timeout(Duration::from_millis(300), host.recv()).await;
        assert!(quiet.is_err(), "unloaded with a request waiting");
        assert!(router.lock().open.contains("s"));

        router.deliver(
            serde_json::json!({"jsonrpc": "2.0", "method": "serverRequest/resolved",
                "params": {"threadId": "s", "requestId": 7}})
            .to_string(),
        );
        async fn asked(
            host: &mut tokio::sync::mpsc::Receiver<HostCommand>,
        ) -> oneshot::Sender<bool> {
            match tokio::time::timeout(Duration::from_secs(10), host.recv()).await {
                Ok(Some(HostCommand::BackgroundWork { thread_id, reply })) => {
                    assert_eq!(thread_id, "s");
                    reply
                }
                _ => panic!("the host wasn't asked about background work"),
            }
        }
        // Busy: it stays, and is asked about again.
        asked(&mut host).await.send(true).unwrap();
        asked(&mut host).await.send(false).unwrap();
        // Idle: closed.
        match tokio::time::timeout(Duration::from_secs(10), host.recv()).await {
            Ok(Some(HostCommand::Request { request, .. })) => {
                assert_eq!(request.method, "thread/unsubscribe");
            }
            _ => panic!("the thread wasn't closed"),
        }
        assert!(!router.lock().open.contains("s"));
    }

    /// A connection is counted among the server's clients before its
    /// `initialize` answer is queued for it, so a client holding its answer
    /// is one `serve/stop` counts and one that hears what every client is
    /// told. With the answer queued first, there was a moment when it had
    /// neither: this holds the state's lock over that moment.
    #[test]
    fn a_connection_is_counted_before_its_initialize_answer_is_out() {
        let dir = tempfile::tempdir().unwrap();
        let mut router = router();
        let file = koda_config::ConfigFile::in_dir(dir.path());
        std::fs::write(file.path(), "modle = \"m\"\n").unwrap();
        Arc::get_mut(&mut router).unwrap().config_file = file;
        let outbox = Arc::new(Outbox::bounded(8));
        let state = router.lock();
        std::thread::scope(|scope| {
            let admitting = scope.spawn(|| router.admit(1, &outbox, "the answer".to_string()));
            // The other thread has got as far as the lock, which this one
            // holds: whatever it does before counting the connection is done.
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while router.at_the_lock.load(Ordering::SeqCst) == 0 {
                assert!(std::time::Instant::now() < deadline, "never admitted");
                std::thread::yield_now();
            }
            assert!(!state.connections.contains_key(&1));
            assert_eq!(
                outbox.waiting(),
                Vec::<String>::new(),
                "the answer is out, and the connection isn't counted yet"
            );
            drop(state);
            admitting.join().unwrap();
        });
        assert!(router.lock().connections.contains_key(&1));
        assert!(router.busy_reason(None).is_some(), "serve/stop counts it");
        // The answer first, then the warnings, as each client is told them.
        let waiting = outbox.waiting();
        assert_eq!(waiting.len(), 2, "{waiting:?}");
        assert_eq!(waiting[0], "the answer");
        assert!(waiting[1].contains("configWarning"), "{waiting:?}");
    }

    /// A thread the host closed by itself, as after an archive it had to refuse,
    /// is opened again for the client that resumes it. The router still had it
    /// for open, and every window was told that it isn't. Where another client
    /// has opened it by then, this one joins it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_thread_the_host_closed_is_opened_again() {
        for opened_meanwhile in [false, true] {
            let (router, mut host) = router_unloading_after(Duration::from_secs(60));
            router.lock().open.insert("s".to_string());
            let outbox = Arc::new(Outbox::bounded(8));
            router.admit(1, &outbox, "the answer".to_string());
            let mut client = Connection {
                id: 1,
                router: Arc::clone(&router),
                outbox: Arc::clone(&outbox),
                execs: Arc::default(),
                watches: Arc::default(),
                answering: tokio::task::JoinSet::new(),
                ready: true,
                initialized: Value::Null,
            };
            let request = serde_json::json!({
                "jsonrpc": "2.0", "id": 7, "method": "thread/resume", "params": {"threadId": "s"},
            });
            let request = serde_json::from_value(request).unwrap();
            assert!(client.request(request).await.is_continue());

            let refused = |why: &str| ErrorObject::new(codes::INVALID_REQUEST, why);
            let Some(HostCommand::Join { reply, .. }) = host.recv().await else {
                panic!("it is asked to join first");
            };
            reply.send(Err(refused("thread s isn't open"))).unwrap();
            let Some(HostCommand::Request { request, reply, .. }) = host.recv().await else {
                panic!("then it is resumed");
            };
            assert_eq!(request.method, "thread/resume");
            if opened_meanwhile {
                let already = format!("thread s{}", crate::host::ALREADY_OPEN);
                assert!(reply.send(Err(refused(&already))).is_ok());
                let Some(HostCommand::Join { token, reply, .. }) = host.recv().await else {
                    panic!("and joined after all");
                };
                assert!(router.lock().joining.contains_key(&token));
                reply.send(Ok(())).unwrap();
            } else {
                // What it says as it opens waits for the client.
                let warning = r#"{"method":"warning","params":{"threadId":"s"}}"#;
                router.deliver(warning.to_string());
                let opened = serde_json::json!({"thread": {"id": "s"}});
                assert!(reply.send(Ok(opened)).is_ok());
            }
            client.answering.join_all().await;
            assert!(router.lock().opened_again.is_empty());
            if !opened_meanwhile {
                assert_eq!(outbox.waiting().len(), 3, "its answer, once");
                assert!(outbox.waiting()[1].contains("\"warning\""));
                assert!(outbox.waiting()[2].contains("\"result\""));
                assert!(router.lock().subscribers["s"].contains(&1));
            }
        }
    }

    /// A client refused for a message over the limit is read until it
    /// closes, however slowly it sends the rest: closing first, with its
    /// bytes unread, resets the connection on Linux. The server read on for
    /// one second, which a client still writing after that outlasted. It
    /// stops for one that never closes, and for one that sends without end.
    #[tokio::test(start_paused = true)]
    async fn an_over_limit_client_is_read_until_it_closes() {
        use tokio::io::AsyncWriteExt;
        let (mut client, mut server) = tokio::io::duplex(64);
        let sending = tokio::spawn(async move {
            // The clock is the test's: ten seconds pass at once.
            tokio::time::sleep(Duration::from_secs(10)).await;
            client.write_all(&[b'a'; 1000]).await.unwrap();
        });
        assert_eq!(
            discard_until_closed(&mut server, DISCARD_WAIT, DISCARD_BYTES).await,
            Discarded::Closed
        );
        sending.await.unwrap();

        let (_open, mut server) = tokio::io::duplex(64);
        assert_eq!(
            discard_until_closed(&mut server, DISCARD_WAIT, DISCARD_BYTES).await,
            Discarded::TimedOut
        );

        let (mut client, mut server) = tokio::io::duplex(64);
        let sending =
            tokio::spawn(async move { while client.write_all(&[b'a'; 64]).await.is_ok() {} });
        assert_eq!(
            discard_until_closed(&mut server, DISCARD_WAIT, 1000).await,
            Discarded::TooMuch
        );
        drop(server);
        sending.await.unwrap();
    }

    #[test]
    fn the_open_file_limit_is_raised() {
        raise_open_file_limit().unwrap();
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit fills in the rlimit it is given.
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) },
            0
        );
        assert!(
            limit.rlim_cur >= limit.rlim_max.min(OPEN_FILE_LIMIT),
            "{}",
            limit.rlim_cur
        );
    }
}
