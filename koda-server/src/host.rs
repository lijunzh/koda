//! The host: the task that owns Koda's engine state and answers requests.
//!
//! It takes requests in their wire form and answers with a JSON value or a
//! JSON-RPC error, whatever the transport, so the in-process client and a
//! `koda serve --stdio` ([`crate::stdio`]) share one contract. Codex's in-process app-server
//! does the same (`app-server/src/in_process.rs`).
//!
//! Each request is answered on its own task, so a slow one never holds up
//! the rest; shutting down cancels whatever is still running. Each open
//! thread has a task of its own ([`crate::thread`]), which runs its turns
//! and answers the requests about them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicI64;
use std::sync::{Arc, OnceLock, PoisonError};
use std::time::Duration;

use koda_core::config::KodaConfig;
use koda_core::tools::thread_archive::MatchTier;
use koda_protocol::ClientRequest;
use koda_protocol::ServerNotification;
use koda_protocol::initialize::{ClientInfo, InitializeResponse, ServerInfo};
use koda_protocol::project as wire;
use koda_protocol::rpc::{self, ErrorObject, RequestId, codes};
use koda_protocol::state::{SandboxState, StateReadResponse};
use koda_protocol::thread::{
    SortDirection, ThreadArchiveResponse, ThreadArchivedNotification, ThreadDeleteResponse,
    ThreadDeletedNotification, ThreadListCwd, ThreadListParams, ThreadListResponse,
    ThreadSearchParams, ThreadSearchResponse, ThreadSearchResult, ThreadSortKey, ThreadSourceKind,
    ThreadStartParams, ThreadStartResponse, ThreadUnarchiveResponse, ThreadUnarchivedNotification,
    ThreadUnsubscribeResponse, ThreadUnsubscribeStatus,
};
use koda_state::db::Database;
use serde_json::Value;
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};

use crate::events::Outgoing;
use crate::thread::{
    self, GoalRequest, OpenRequests, ThreadCommand, ThreadContext, ThreadHandles, internal, invalid,
};

pub(crate) mod folder_access;
mod job_keeper;
mod mac_apps;
mod memories;
mod thread_archive;
mod thread_post;

/// Koda's worktrees folder, in its config folder, as `koda --worktree`
/// uses it.
const WORKTREES: &str = "worktrees";

/// Open threads' in-process handles, by id; shared with the client.
pub(crate) type HandleMap = Arc<std::sync::Mutex<HashMap<String, ThreadHandles>>>;

/// How long a thread being closed gets to stop its turn; one that hasn't
/// by then is cut off ([`OpenThread::cut_off`]). A turn bounds its own
/// wind-down at five seconds; the client stops the host by force after its
/// own five, so this is under both.
const THREAD_STOP: Duration = Duration::from_secs(4);

/// An open thread: where its commands go, and what stops it by force.
#[derive(Clone)]
struct OpenThread {
    commands: mpsc::UnboundedSender<ThreadCommand>,
    /// What the thread sends its clients by, to say its turn's end for it
    /// if its task has to be stopped.
    sink: Arc<thread::HostSink>,
    /// Its task.
    task: tokio::task::AbortHandle,
}

impl OpenThread {
    fn send(&self, command: ThreadCommand) -> Result<(), mpsc::error::SendError<ThreadCommand>> {
        self.commands.send(command)
    }

    /// Stop the thread where it stands: it was told to stop and hasn't
    /// within [`THREAD_STOP`]. The end of the turn it was running is said
    /// first, with its waiting requests withdrawn, and then its task is
    /// stopped, as Codex aborts a task that doesn't stop in its grace and
    /// still sends `TurnAborted`. A client always sees a turn end, and
    /// before it hears the thread was archived, deleted or closed.
    async fn cut_off(&self) {
        let secs = THREAD_STOP.as_secs();
        self.sink
            .cut_off(&format!(
                "the turn did not stop within {secs}s of its thread closing"
            ))
            .await;
        self.task.abort();
    }
}

/// How many threads `thread/list` gives without a limit.
const DEFAULT_LIST_LIMIT: u32 = 50;

/// Where a page of `thread/list` or `thread/search` ended: its last
/// thread's sort time, in Unix seconds, and its place in the order
/// threads were made. Opaque to clients.
#[derive(serde::Serialize, serde::Deserialize)]
struct ListCursor {
    at: i64,
    seq: i64,
}

impl ListCursor {
    /// The cursor that goes on after `thread`.
    fn after(thread: &koda_state::thread_store::ThreadInfo, by_updated: bool) -> Self {
        Self {
            at: if by_updated {
                thread.updated_unix
            } else {
                thread.created_unix
            },
            seq: thread.sequence,
        }
    }
}

/// Where a page of `thread/search` ended: as [`ListCursor`], with the
/// tier the search's first page was decided in when that isn't the exact
/// text, so the pages after it go on by the same rule.
#[derive(serde::Serialize, serde::Deserialize)]
struct SearchCursor {
    #[serde(flatten)]
    end: ListCursor,
    /// The tier's place in [`SEARCH_TIERS`].
    #[serde(default, skip_serializing_if = "is_zero")]
    tier: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// The tiers of a search, the strictest first, as a cursor numbers them.
const SEARCH_TIERS: [MatchTier; 4] = [
    MatchTier::Exact,
    MatchTier::Separators,
    MatchTier::Words,
    MatchTier::Scattered,
];

/// How many threads `thread/search` gives without a limit, and at most:
/// Codex's `thread/search`'s.
const DEFAULT_SEARCH_LIMIT: u32 = 25;
const MAX_SEARCH_LIMIT: u32 = 100;

/// How many candidates a search takes from the store at a time. Each page
/// is a pass over the stored text, so they are large and few.
const SEARCH_SCAN_PAGE: i64 = 256;

/// The longest `searchTerm` `thread/search` takes, in characters.
const MAX_SEARCH_TERM: usize = 1000;

/// Which threads `thread/list` and `thread/search` cover, in what order
/// and from where: the parameters they share.
struct Listing<'a> {
    /// The method, for what a refusal says.
    method: &'static str,
    cwd: Option<&'a ThreadListCwd>,
    source_kinds: Option<&'a [ThreadSourceKind]>,
    archived: Option<bool>,
    sort_key: Option<ThreadSortKey>,
    sort_direction: Option<SortDirection>,
    cursor: Option<&'a str>,
}

/// What a scan of the threads for a query found by one tier's rule
/// ([`Host::scan_threads`]).
#[derive(Default)]
struct Scanned {
    /// The threads that match, in the scan's order, each with its first
    /// match.
    found: Vec<(
        koda_state::thread_store::ThreadInfo,
        crate::thread_search::Found,
    )>,
    /// Whether another thread matches after these.
    more: bool,
}

/// The threads one search has read, each with the first of the search's
/// tiers it matches by and where, or with none: a search scans the
/// threads more than once ([`Host::search_by_tier`]) and reads each once.
struct Seen {
    /// The tiers each thread is matched against, the strictest first.
    tiers: Vec<MatchTier>,
    threads: HashMap<String, Option<(MatchTier, crate::thread_search::Found)>>,
}

impl Seen {
    fn of(tiers: Vec<MatchTier>) -> Self {
        Self {
            tiers,
            threads: HashMap::new(),
        }
    }
}

/// The longest name `thread/name/set` takes, in characters.
const MAX_THREAD_NAME: usize = 100;

/// A request's answer: the method's response as JSON, or an error.
pub(crate) type Answer = Result<Value, ErrorObject>;

/// What a transport tells the host once a client has the answer `result`
/// to its `method`: a thread it resumed goes on
/// ([`HostCommand::Resumed`]).
pub(crate) fn after_answer(method: &str, result: &Value) -> Option<HostCommand> {
    if method != <koda_protocol::methods::ThreadResume as koda_protocol::Method>::NAME {
        return None;
    }
    let thread_id = result["thread"]["id"].as_str()?.to_string();
    Some(HostCommand::Resumed { thread_id })
}

/// What a client sends the host.
pub(crate) enum HostCommand {
    /// Answer `request` on `reply`. `client` is the name the connection
    /// it came over gave in `initialize`; without one, the host's own
    /// client sent it.
    Request {
        request: rpc::Request,
        reply: oneshot::Sender<Answer>,
        client: Option<Arc<str>>,
    },
    /// The client's answer to the server request `id`.
    Response { id: RequestId, result: Answer },
    /// Make thread `thread_id`'s task panic, for testing how that ends.
    #[cfg(test)]
    PanicThread { thread_id: String },
    /// The client that resumed thread `thread_id` has the answer: the
    /// thread takes its idle step, so an active goal goes on at once, as
    /// Codex's `thread/resume` runs its idle hook after answering. Sent by
    /// the transport, which knows when the client can hear the turn.
    Resumed { thread_id: String },
    /// A client asked to join the open thread `thread_id`: have the
    /// thread put itself, as it stands, on the message queue under
    /// `token`. An error on `reply` if it isn't open here.
    Join {
        thread_id: String,
        token: u64,
        reply: oneshot::Sender<Result<(), ErrorObject>>,
    },
    /// Whether open thread `thread_id` has background work going on: a
    /// background agent or command running, or one's end not yet told to
    /// the model, which starts a turn. `false` on `reply` for a thread not
    /// open here. The socket's router asks before it closes a thread
    /// nobody is using, as Codex's eviction of a running agent's thread
    /// answers `Busy`.
    BackgroundWork {
        thread_id: String,
        reply: oneshot::Sender<bool>,
    },
    /// The threads whose background agents the process before this one
    /// cut off as it stopped, on `reply`: `koda serve` opens them as it
    /// starts, so the agents go on at once ([`crate::thread::carry_over`]).
    Interrupted { reply: oneshot::Sender<Vec<String>> },
    /// Stop every thread and the host; say so on `done`.
    Shutdown { done: oneshot::Sender<()> },
}

/// What a host is started with.
pub(crate) struct HostArgs {
    /// What new threads start with.
    pub config: KodaConfig,
    /// `~/.config/koda/config.toml`.
    pub config_file: koda_config::ConfigFile,
    /// What the client is told about the config file after `initialize`.
    pub config_warnings: Vec<koda_protocol::config::ConfigWarningNotification>,
    /// The project threads work in.
    pub project_root: PathBuf,
    /// Where threads are stored.
    pub db: Database,
    /// The way to the scheduler, in a shared server.
    pub jobs: Option<Arc<crate::scheduler::Jobs>>,
    /// This machine's sandbox, which the mode rules and `state/read` use.
    pub sandbox: SandboxState,
    /// The client's queue of notifications and server requests.
    pub events: mpsc::UnboundedSender<Outgoing>,
}

/// Start a host on its own task.
pub(crate) fn spawn(args: HostArgs) -> (mpsc::Sender<HostCommand>, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel(64);
    let (ended, ended_rx) = mpsc::unbounded_channel();
    let host = Host::new(args, ended);
    (tx, tokio::spawn(run(host, rx, ended_rx)))
}

/// How the refusal to open an open thread ends: the router lets the client join
/// it then.
pub(crate) const ALREADY_OPEN: &str = " is already open";

struct Host {
    /// The host itself, for what it hands a thread that outlives the
    /// request that opened it ([`thread_archive::HostArchive`]).
    me: std::sync::Weak<Host>,
    /// What every thread shares; its config is what new threads start with.
    context: ThreadContext,
    /// Set by `initialize`; until then every other request is refused.
    client: OnceLock<ClientInfo>,
    /// Whether the config last read had a `[folder_access]` list
    /// ([`folder_access`]).
    has_folder_list: std::sync::atomic::AtomicBool,
    /// What reads the Mac's own apps ([`mac_apps`]); `None` where there is nothing
    /// to.
    mac_reader: Option<crate::mac_apps::Reader>,
    /// Sent once, right after `initialize` is answered.
    config_warnings: std::sync::Mutex<Vec<koda_protocol::config::ConfigWarningNotification>>,
    /// Open threads, by id.
    threads: Mutex<HashMap<String, OpenThread>>,
    /// Open threads' in-process handles, by id.
    handles: HandleMap,
    /// Their tasks. Dropping the host stops them.
    tasks: Mutex<JoinSet<()>>,
    /// Told when a thread's task ends, with the panic's message if it
    /// failed.
    ended: mpsc::UnboundedSender<(String, Option<String>)>,
    /// `fuzzyFileSearch` requests in flight, by cancellation token.
    searches: crate::fuzzy_file_search::PendingSearches,
    /// The passes that extract memory from past threads.
    memories: memories::Memories,
    /// Held from a change to a job until every client is told of it, so that
    /// they hear of two in the order they were made. The scheduler's too.
    job_changes: Arc<Mutex<()>>,
}

/// The host as its threads' tasks reach it ([`thread::TurnWatch`]).
struct Watch(std::sync::Weak<Host>);

impl thread::TurnWatch for Watch {
    fn user_turn(&self, thread_id: &str, config: &KodaConfig) {
        if let Some(host) = self.0.upgrade() {
            host.memory_pass_asked(thread_id, config);
        }
    }

    fn turn_starting(&self) {
        if let Some(host) = self.0.upgrade() {
            host.memory_pass_makes_way();
        }
    }

    fn turn_ended(&self) {
        if let Some(host) = self.0.upgrade() {
            host.memory_pass_after_turn();
        }
    }
}

async fn run(
    host: Arc<Host>,
    mut commands: mpsc::Receiver<HostCommand>,
    mut ended: mpsc::UnboundedReceiver<(String, Option<String>)>,
) {
    let mut running = JoinSet::new();
    // Each thread's last ordered request, as it will be when done: the next
    // one for the thread waits for it.
    let mut last_of: HashMap<String, oneshot::Receiver<()>> = HashMap::new();
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(HostCommand::Request { request, reply, client }) => {
                    let host = Arc::clone(&host);
                    // A thread's requests run in the order they came, as
                    // Codex queues a thread's: a settings update then a
                    // turn, or a turn then its interrupt, can't swap. The
                    // rest run at once.
                    let after = match ordered_thread(&request) {
                        Some(thread) => {
                            let (done, finished) = oneshot::channel::<()>();
                            let before = last_of.insert(thread, finished);
                            Some((before, done))
                        }
                        None => None,
                    };
                    running.spawn(async move {
                        let done = match after {
                            Some((before, done)) => {
                                if let Some(before) = before {
                                    let _ = before.await;
                                }
                                Some(done)
                            }
                            None => None,
                        };
                        host.handle(request, reply, client).await;
                        drop(done);
                    });
                    // Threads whose requests have all finished need no entry.
                    last_of.retain(|_, finished| {
                        !matches!(finished.try_recv(), Err(oneshot::error::TryRecvError::Closed))
                    });
                }
                Some(HostCommand::Response { id, result }) => host.route(id, result).await,
                #[cfg(test)]
                Some(HostCommand::PanicThread { thread_id }) => {
                    if let Some(thread) = host.threads.lock().await.get(&thread_id) {
                        let _ = thread.send(ThreadCommand::Panic);
                    }
                }
                Some(HostCommand::Resumed { thread_id }) => {
                    let open = host.threads.lock().await.get(&thread_id).cloned();
                    if let Some(commands) = open {
                        let _ = commands.send(ThreadCommand::Resumed);
                    }
                }
                Some(HostCommand::Join { thread_id, token, reply }) => {
                    let open = host.threads.lock().await.get(&thread_id).cloned();
                    match open {
                        Some(commands) => {
                            if let Err(refused) =
                                commands.send(ThreadCommand::Join { token, reply })
                            {
                                refused.0.refuse(invalid(format!(
                                    "thread {thread_id} has closed"
                                )));
                            }
                        }
                        None => {
                            let _ = reply
                                .send(Err(invalid(format!("thread {thread_id} isn't open"))));
                        }
                    }
                }
                Some(HostCommand::BackgroundWork { thread_id, reply }) => {
                    let busy = host
                        .agent(&thread_id)
                        .is_ok_and(|agent| agent.tools.bg_registry.is_awaited());
                    let _ = reply.send(busy);
                }
                Some(HostCommand::Interrupted { reply }) => {
                    let _ = reply.send(host.interrupted_threads().await);
                }
                Some(HostCommand::Shutdown { done }) => {
                    running.shutdown().await;
                    host.stop_threads().await;
                    let _ = done.send(());
                    return;
                }
                // Every client is gone.
                None => {
                    host.stop_threads().await;
                    return;
                }
            },
            // A thread's task ended: reap it, and forget one that failed,
            // so it can be opened again.
            Some((thread, failed)) = ended.recv() => {
                host.reap().await;
                if let Some(message) = failed {
                    host.forget_failed(&thread, &message).await;
                }
            }
            Some(finished) = running.join_next(), if !running.is_empty() => {
                if let Err(error) = finished
                    && error.is_panic()
                {
                    tracing::error!("a request handler panicked: {error}");
                }
            }
        }
    }
}

/// What a panic said, as the text it was given.
fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|text| text.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic".to_string())
}

/// The thread a request must wait its turn in, if it is one that changes
/// a thread or its turns, as Codex serializes `turn/*` and a thread's
/// updates by thread. Those that change projects wait for each other, as
/// in Codex. Reads run at once.
fn ordered_thread(request: &rpc::Request) -> Option<String> {
    const ORDERED: &[&str] = &[
        "thread/start",
        "thread/resume",
        "thread/fork",
        "thread/delete",
        "thread/archive",
        "thread/unarchive",
        "thread/name/set",
        "thread/metadata/update",
        "thread/settings/update",
        "thread/compact/start",
        "thread/revert",
        "thread/heldBack/answer",
        "thread/unsubscribe",
        "thread/goal/set",
        "thread/goal/clear",
        "turn/start",
        "review/start",
        "turn/steer",
        "turn/interrupt",
    ];
    const PROJECTS: &[&str] = &[
        "project/create",
        "project/update",
        "project/move",
        "project/delete",
    ];
    if PROJECTS.contains(&request.method.as_str()) {
        // No thread's id.
        return Some("project".into());
    }
    if !ORDERED.contains(&request.method.as_str()) {
        return None;
    }
    request.params.as_ref()?["threadId"]
        .as_str()
        .map(str::to_string)
}

impl Host {
    /// A host with no thread open, which tells `ended` when a thread's
    /// task ends.
    fn new(args: HostArgs, ended: mpsc::UnboundedSender<(String, Option<String>)>) -> Arc<Self> {
        let job_changes = args.jobs.as_ref().map(|jobs| Arc::clone(&jobs.changes));
        let job_changes = job_changes.unwrap_or_default();
        let folder = args.config_file.path().parent();
        let mac_reader = folder.and_then(crate::mac_apps::Reader::find);
        Arc::new_cyclic(|me| Host {
            me: me.clone(),
            context: ThreadContext {
                config: args.config,
                config_file: args.config_file,
                project_root: args.project_root,
                db: args.db,
                jobs: args.jobs,
                sandbox: args.sandbox,
                events: args.events,
                request_ids: Arc::new(AtomicI64::new(0)),
                open_requests: OpenRequests::default(),
                statuses: thread::Statuses::default(),
                run_checked: Arc::default(),
                turns: Arc::new(Watch(me.clone())),
            },
            handles: HandleMap::default(),
            client: OnceLock::new(),
            has_folder_list: std::sync::atomic::AtomicBool::new(false),
            mac_reader,
            config_warnings: std::sync::Mutex::new(args.config_warnings),
            threads: Mutex::new(HashMap::new()),
            tasks: Mutex::new(JoinSet::new()),
            ended,
            searches: crate::fuzzy_file_search::PendingSearches::default(),
            memories: memories::Memories::default(),
            job_changes,
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm for each request the host answers; the match is exhaustive, so a new request doesn't compile until it has an arm"
    )]
    async fn handle(
        &self,
        request: rpc::Request,
        reply: oneshot::Sender<Answer>,
        client: Option<Arc<str>>,
    ) {
        let request = match ClientRequest::try_from(request) {
            Ok(request) => request,
            Err(e) => {
                let _ = reply.send(Err(e.to_error_object()));
                return;
            }
        };
        let (thread_id, command) = match request {
            ClientRequest::Initialize { params, .. } => {
                let answer = self.initialize(params.client_info);
                let initialized = answer.is_ok();
                let _ = reply.send(answer);
                // After the answer, as Codex sends its config warnings.
                if initialized {
                    let warnings = std::mem::take(
                        &mut *self
                            .config_warnings
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner),
                    );
                    for warning in warnings {
                        let _ = self.context.events.send(Outgoing::Notification(
                            koda_protocol::ServerNotification::ConfigWarning(warning),
                        ));
                    }
                    // A Claude model Anthropic has released that this Koda
                    // doesn't support yet, said once, when the Models API
                    // answers (it needs a key; without one, nothing).
                    let events = self.context.events.clone();
                    tokio::spawn(async move {
                        if let Some(ids) = koda_core::model_alias::ensure_live_claude_ids().await {
                            for message in koda_core::model_alias::new_model_notices(ids) {
                                let _ = events.send(Outgoing::Notification(
                                    koda_protocol::ServerNotification::Warning(
                                        koda_protocol::server::WarningNotification {
                                            thread_id: None,
                                            message,
                                        },
                                    ),
                                ));
                            }
                        }
                    });
                }
                return;
            }
            _ if self.client.get().is_none() => {
                let _ = reply.send(Err(invalid("Not initialized")));
                return;
            }
            ClientRequest::StateRead { .. } => {
                let _ = reply.send(self.state().await.and_then(to_json));
                return;
            }
            ClientRequest::ThreadStart { params, .. } => {
                let origin = self.origin(client.as_deref(), params.ephemeral.unwrap_or(false));
                let _ = reply.send(
                    self.start_thread(None, params, origin)
                        .await
                        .and_then(to_json),
                );
                return;
            }
            // Codex's `thread/resume`: the stored thread, with its turns.
            // One the server has open is joined before it gets here.
            ClientRequest::ThreadResume { params, .. } => {
                let origin = self.origin(client.as_deref(), false);
                let koda_protocol::thread::ThreadResumeParams {
                    thread_id,
                    approval_policy,
                    model_provider,
                    base_url,
                    model,
                    cwd,
                    config,
                } = params;
                if let Err(archived) = self.refuse_archived(&thread_id).await {
                    let _ = reply.send(Err(archived));
                    return;
                }
                if let Err(owned) = self.refuse_sub_agent(&thread_id).await {
                    let _ = reply.send(Err(owned));
                    return;
                }
                // Without a folder, the thread's own, as Codex's
                // `thread/resume` falls back to the thread's stored cwd: a
                // client that resumes by id (the desktop app) gets the
                // thread where it was, not the server's folder.
                let cwd = match cwd {
                    Some(cwd) => Some(cwd),
                    None => match self.stored_folder(&thread_id).await {
                        Ok(folder) => folder,
                        Err(e) => {
                            let _ = reply.send(Err(e));
                            return;
                        }
                    },
                };
                let start = ThreadStartParams {
                    approval_policy,
                    model_provider,
                    base_url,
                    model,
                    cwd,
                    config,
                    ..Default::default()
                };
                let resumed =
                    self.start_thread(Some(thread_id), start, origin)
                        .await
                        .map(|started| koda_protocol::thread::ThreadResumeResponse {
                            thread: started.thread,
                        });
                let _ = reply.send(resumed.and_then(to_json));
                return;
            }
            ClientRequest::ModelList { params, .. } => {
                let answer = crate::settings::list_models(
                    &self.context.config,
                    &self.saved_endpoints(),
                    params,
                )
                .await;
                let _ = reply.send(answer.and_then(to_json));
                return;
            }
            ClientRequest::ConfigRead { params, .. } => {
                let read = crate::config_file::read(&self.context.config_file, &params);
                let _ = reply.send(read.and_then(to_json));
                return;
            }
            ClientRequest::ConfigBatchWrite { params, .. } => {
                let limit_written = params
                    .edits
                    .iter()
                    .any(|edit| edit.key_path == "model_auto_compact_token_limit");
                let written = crate::config_file::write(&self.context.config_file, params);
                // The auto-compact limit holds for open threads too, as the
                // app's Context card sets it: now when idle, else once the
                // turn has ended.
                if written.is_ok()
                    && limit_written
                    && let Ok(loaded) = crate::config_file::load(&self.context.config_file)
                {
                    let limit = crate::config_file::auto_compact_limit(&loaded.config);
                    for thread in self.threads.lock().await.values() {
                        let _ = thread.send(ThreadCommand::AutoCompactLimit { limit });
                    }
                }
                let _ = reply.send(written.and_then(to_json));
                return;
            }
            ClientRequest::ModelProviderApiKeySet { params, .. } => {
                let set = crate::settings::set_api_key(
                    &self.context.db,
                    &params.provider_id,
                    &params.api_key,
                )
                .await;
                if set.is_ok() {
                    self.take_new_key(&params.provider_id).await;
                }
                let _ =
                    reply.send(set.and_then(|()| {
                        to_json(koda_protocol::config::ModelProviderApiKeyResponse {})
                    }));
                return;
            }
            ClientRequest::ModelProviderApiKeyRemove { params, .. } => {
                let removed =
                    crate::settings::remove_api_key(&self.context.db, &params.provider_id).await;
                if removed.is_ok() {
                    self.take_new_key(&params.provider_id).await;
                }
                let _ =
                    reply.send(removed.and_then(|()| {
                        to_json(koda_protocol::config::ModelProviderApiKeyResponse {})
                    }));
                return;
            }
            ClientRequest::MacAppsRead { .. } => {
                let _ = reply.send(self.mac_apps(None).await.and_then(to_json));
                return;
            }
            ClientRequest::MacAppsAccessRequest { params, .. } => {
                let asked = self.mac_apps(Some(params.app)).await;
                let _ = reply.send(asked.and_then(to_json));
                return;
            }
            ClientRequest::WebSearchApiKeyRead { .. } => {
                let _ = reply.send(to_json(crate::settings::web_search_key()));
                return;
            }
            ClientRequest::WebSearchApiKeySet { params, .. } => {
                let set =
                    crate::settings::set_web_search_key(&self.context.db, &params.api_key).await;
                let _ = reply.send(
                    set.and_then(|()| to_json(koda_protocol::config::WebSearchApiKeyResponse {})),
                );
                return;
            }
            ClientRequest::WebSearchApiKeyRemove { .. } => {
                let removed = crate::settings::remove_web_search_key(&self.context.db).await;
                let _ = reply.send(
                    removed
                        .and_then(|()| to_json(koda_protocol::config::WebSearchApiKeyResponse {})),
                );
                return;
            }
            ClientRequest::McpServerStatusList { params, .. } => {
                let _ = reply.send(self.mcp_status(params).await.and_then(to_json));
                return;
            }
            ClientRequest::McpServerRefresh { .. } => {
                // Each open thread takes the stored servers now when idle,
                // or once its turn has ended. Answered once the idle ones
                // have, so a list that follows shows the change.
                let mut taken = Vec::new();
                for thread in self.threads.lock().await.values() {
                    let (done, rx) = oneshot::channel();
                    if thread.send(ThreadCommand::ReloadMcp { done }).is_ok() {
                        taken.push(rx);
                    }
                }
                for rx in taken {
                    let _ = tokio::time::timeout(THREAD_STOP, rx).await;
                }
                let _ = reply.send(to_json(koda_protocol::mcp::McpServerRefreshResponse {}));
                return;
            }
            ClientRequest::McpServerOauthLogin { params, .. } => {
                let login =
                    crate::mcp::oauth_login(&self.context.config_file, &params.name, params.scopes)
                        .await;
                let login = match login {
                    Ok(login) => login,
                    Err(e) => {
                        let _ = reply.send(Err(e));
                        return;
                    }
                };
                let _ = reply.send(to_json(koda_protocol::mcp::McpServerOauthLoginResponse {
                    authorization_url: login.authorization_url.clone(),
                }));
                // The browser comes back later: then the tokens are stored,
                // the client is told, and open threads reconnect.
                let events = self.context.events.clone();
                let host = self.me.clone();
                let name = params.name;
                tokio::spawn(async move {
                    let result = login.wait().await;
                    let success = result.is_ok();
                    let _ = events.send(Outgoing::Notification(
                        koda_protocol::ServerNotification::McpServerOauthLoginCompleted(
                            koda_protocol::mcp::McpServerOauthLoginCompletedNotification {
                                name,
                                success,
                                error: result.err().map(|e| format!("{e:#}")),
                            },
                        ),
                    ));
                    // Those open now: one opened while the browser asked, too.
                    if success && let Some(host) = host.upgrade() {
                        for thread in host.threads.lock().await.values() {
                            let (done, _rx) = oneshot::channel();
                            let _ = thread.send(ThreadCommand::ReloadMcp { done });
                        }
                    }
                });
                return;
            }
            ClientRequest::McpServerOauthLogout { params, .. } => {
                let removed = crate::mcp::oauth_logout(&self.context.config_file, &params.name);
                let _ = reply.send(removed.and_then(|removed| {
                    to_json(koda_protocol::mcp::McpServerOauthLogoutResponse { removed })
                }));
                return;
            }
            ClientRequest::ModelProviderList { .. } => {
                let _ = reply.send(to_json(crate::settings::list_providers(
                    &self.context.config,
                )));
                return;
            }
            ClientRequest::ThreadBackgroundTerminalsList { params, .. } => {
                let listed = self
                    .agent(&params.thread_id)
                    .map(|agent| crate::background::list(&agent));
                let _ = reply.send(listed.and_then(to_json));
                return;
            }
            ClientRequest::ThreadBackgroundTerminalsRead { params, .. } => {
                let read = self
                    .agent(&params.thread_id)
                    .and_then(|agent| crate::background::read(&agent, &params.process_id));
                let _ = reply.send(read.and_then(to_json));
                return;
            }
            ClientRequest::ThreadBackgroundTerminalsTerminate { params, .. } => {
                let stopped = self
                    .agent(&params.thread_id)
                    .and_then(|agent| crate::background::terminate(&agent, &params.process_id));
                let _ = reply.send(stopped.and_then(to_json));
                return;
            }
            ClientRequest::ThreadBackgroundTerminalsClean { params, .. } => {
                let cleaned = self
                    .agent(&params.thread_id)
                    .map(|agent| crate::background::clean(&agent));
                let _ = reply.send(cleaned.and_then(to_json));
                return;
            }
            ClientRequest::AgentList { params, .. } => {
                let listed = self
                    .agent(&params.thread_id)
                    .map(|agent| crate::background::list_agents(&agent));
                let _ = reply.send(listed.and_then(to_json));
                return;
            }
            ClientRequest::SkillsList { params, .. } => {
                let listed =
                    crate::skills::list(params, &self.context.project_root, self.koda_home());
                let _ = reply.send(to_json(listed));
                return;
            }
            ClientRequest::GitDiffToRemote { params, .. } => {
                // git can take a while on a large tree: answered from a task
                // of its own, so other requests don't wait on it.
                tokio::spawn(async move {
                    let answer = git_diff_to_remote(params).await;
                    let _ = reply.send(answer.and_then(to_json));
                });
                return;
            }
            // A connection's own processes: the shared server serves them
            // on each connection (`socket.rs`); a host in the client's
            // process has none.
            ClientRequest::CommandExec { .. }
            | ClientRequest::CommandExecWrite { .. }
            | ClientRequest::CommandExecResize { .. }
            | ClientRequest::CommandExecTerminate { .. } => {
                let _ = reply.send(Err(ErrorObject::new(
                    codes::INVALID_REQUEST,
                    "command/exec needs Koda's shared server (koda serve)",
                )));
                return;
            }
            // Speech recognition is the shared server's (`dictation/`), one for all.
            ClientRequest::DictationRead { .. }
            | ClientRequest::DictationModelDownload { .. }
            | ClientRequest::DictationModelCancel { .. }
            | ClientRequest::DictationStart { .. }
            | ClientRequest::DictationAppendAudio { .. }
            | ClientRequest::DictationFinish { .. }
            | ClientRequest::DictationCancel { .. } => {
                let _ = reply.send(Err(ErrorObject::new(
                    codes::INVALID_REQUEST,
                    "dictation needs Koda's shared server (koda serve)",
                )));
                return;
            }
            // Watches are a connection's too (`fs_watch.rs`).
            ClientRequest::FsWatch { .. } | ClientRequest::FsUnwatch { .. } => {
                let _ = reply.send(Err(ErrorObject::new(
                    codes::INVALID_REQUEST,
                    "fs/watch needs Koda's shared server (koda serve)",
                )));
                return;
            }
            // The client's own file operations, as Codex's `fs/*`: answered
            // from a task, so a slow disk keeps no other request waiting.
            ClientRequest::FsReadFile { params, .. } => {
                tokio::spawn(async move {
                    let _ = reply.send(
                        crate::fs_requests::read_file(params)
                            .await
                            .and_then(to_json),
                    );
                });
                return;
            }
            ClientRequest::FsWriteFile { params, .. } => {
                tokio::spawn(async move {
                    let _ = reply.send(
                        crate::fs_requests::write_file(params)
                            .await
                            .and_then(to_json),
                    );
                });
                return;
            }
            ClientRequest::FsReadDirectory { params, .. } => {
                tokio::spawn(async move {
                    let _ = reply.send(
                        crate::fs_requests::read_directory(params)
                            .await
                            .and_then(to_json),
                    );
                });
                return;
            }
            ClientRequest::FsGetMetadata { params, .. } => {
                tokio::spawn(async move {
                    let _ = reply.send(
                        crate::fs_requests::get_metadata(params)
                            .await
                            .and_then(to_json),
                    );
                });
                return;
            }
            ClientRequest::FuzzyFileSearch { params, .. } => {
                let found =
                    crate::fuzzy_file_search::fuzzy_file_search(&self.searches, params).await;
                let _ = reply.send(found.and_then(to_json));
                return;
            }
            ClientRequest::ThreadList { params, .. } => {
                let _ = reply.send(self.list_threads(params).await.and_then(to_json));
                return;
            }
            ClientRequest::ThreadSearch { params, .. } => {
                let _ = reply.send(self.search_threads(params).await.and_then(to_json));
                return;
            }
            // The shared server on a socket answers this itself. What
            // reaches the host is `koda serve --stdio`, which has one client
            // and ends when it closes stdin, as Codex's stdio app-server
            // does (Codex has no stop request), or a host in the client's
            // process, which ends with it: neither has a server to stop.
            ClientRequest::ServeStop { .. } => {
                let _ = reply.send(Err(invalid(
                    "serve/stop is for the shared server on a socket (koda serve); over stdio, \
                     close stdin to stop Koda, and a host in the client's process stops with \
                     its client"
                        .to_string(),
                )));
                return;
            }
            ClientRequest::ProjectList { .. } => {
                let listed = crate::projects::list(&self.context.db).await;
                let _ = reply.send(listed.and_then(to_json));
                return;
            }
            ClientRequest::ProjectRead { params, .. } => {
                let read = crate::projects::read(&self.context.db, &params.project_id).await;
                let _ = reply
                    .send(read.and_then(|project| to_json(wire::ProjectReadResponse { project })));
                return;
            }
            ClientRequest::ProjectCreate { params, .. } => {
                let _ = reply.send(self.create_project(params).await.and_then(to_json));
                return;
            }
            ClientRequest::ProjectUpdate { params, .. } => {
                let _ = reply.send(self.update_project(params).await.and_then(to_json));
                return;
            }
            ClientRequest::ProjectMove { params, .. } => {
                let _ = reply.send(self.move_project(params).await.and_then(to_json));
                return;
            }
            ClientRequest::ProjectDelete { params, .. } => {
                let removed = self.delete_project(&params.project_id).await;
                let _ = reply.send(removed.and_then(to_json));
                return;
            }
            ClientRequest::JobList { .. } => {
                let _ = reply.send(crate::jobs::list(&self.context.db).await.and_then(to_json));
                return;
            }
            ClientRequest::JobRead { params, .. } => {
                let read = crate::jobs::read(&self.context.db, &params.job_id).await;
                let _ = reply.send(read.and_then(to_json));
                return;
            }
            ClientRequest::JobCreate { params, .. } => {
                let _ = reply.send(self.create_job(params, None).await.and_then(to_json));
                return;
            }
            ClientRequest::JobUpdate { params, .. } => {
                let _ = reply.send(self.update_job(params).await.and_then(to_json));
                return;
            }
            // In a task: the scheduler asks the host for what a run takes.
            ClientRequest::JobRun { params, .. } => {
                let jobs = self.context.jobs.clone();
                tokio::spawn(async move {
                    let _ = reply.send(match jobs {
                        Some(jobs) => jobs.run(params.job_id).await.and_then(to_json),
                        None => Err(invalid("job/run needs Koda's shared server (koda serve)")),
                    });
                });
                return;
            }
            ClientRequest::JobRunsList { params, .. } => {
                let runs = crate::jobs::runs(&self.context.db, params).await;
                let _ = reply.send(runs.and_then(to_json));
                return;
            }
            ClientRequest::JobUndo { params, .. } => {
                let _ = reply.send(self.undo_job(params).await.and_then(to_json));
                return;
            }
            ClientRequest::JobDelete { params, .. } => {
                let removed = self.remove_job(&params.job_id, None).await;
                let _ = reply.send(removed.and_then(to_json));
                return;
            }
            ClientRequest::FeedbackSave { params, .. } => {
                let saved = crate::feedback::save(&self.context.db, params).await;
                let _ = reply.send(saved.and_then(to_json));
                return;
            }
            ClientRequest::ThreadRead { params, .. } => {
                let _ = reply.send(self.read_thread(params).await.and_then(to_json));
                return;
            }
            ClientRequest::ThreadTurnsList { params, .. } => {
                let _ = reply.send(self.list_turns(params).await.and_then(to_json));
                return;
            }
            ClientRequest::ThreadDelete { params, .. } => {
                let _ = reply.send(self.delete_thread(params.thread_id).await.and_then(to_json));
                return;
            }
            ClientRequest::ThreadArchive { params, .. } => {
                let archived = self
                    .archive_thread(
                        params.thread_id,
                        params.discard_worktree_changes.unwrap_or(false),
                    )
                    .await;
                let (answer, threads) = match archived {
                    Ok((answer, threads)) => (to_json(answer), threads),
                    Err(e) => (Err(e), Vec::new()),
                };
                let _ = reply.send(answer);
                self.tell_archived(threads).await;
                return;
            }
            ClientRequest::ThreadUnarchive { params, .. } => {
                let restored = self.unarchive_thread(params.thread_id).await;
                self.answer_then_tell(reply, restored, |thread_id| {
                    ServerNotification::ThreadUnarchived(ThreadUnarchivedNotification { thread_id })
                });
                return;
            }
            ClientRequest::ThreadNameSet { params, .. } => {
                let _ = reply.send(self.set_name(params).await.and_then(to_json));
                return;
            }
            ClientRequest::ThreadMetadataUpdate { params, .. } => {
                let _ = reply.send(self.update_metadata(params).await.and_then(to_json));
                return;
            }
            ClientRequest::ThreadFork { params, .. } => {
                let origin = self.origin(client.as_deref(), params.ephemeral);
                let _ = reply.send(self.fork_thread(params, origin).await.and_then(to_json));
                return;
            }
            ClientRequest::ThreadUnsubscribe { params, .. } => {
                let status = self.unsubscribe(&params.thread_id).await;
                let _ = reply.send(to_json(ThreadUnsubscribeResponse { status }));
                return;
            }
            // A sub-agent's thread isn't open here: its run goes on in the
            // thread that started it, which hands it the text or stops it,
            // as Codex's `turn/steer` and `turn/interrupt` reach a child
            // thread.
            ClientRequest::TurnSteer { params, .. } if !self.is_open(&params.thread_id) => {
                let _ = reply.send(self.steer_sub_agent(params).await.and_then(to_json));
                return;
            }
            ClientRequest::TurnInterrupt { params, .. } if !self.is_open(&params.thread_id) => {
                let _ = reply.send(
                    self.stop_sub_agent(&params.thread_id)
                        .await
                        .and_then(to_json),
                );
                return;
            }
            // The thread's task answers these, a turn's start before its
            // first notification and an interrupt once the turn has stopped.
            ClientRequest::TurnStart { params, .. } => (
                params.thread_id.clone(),
                ThreadCommand::StartTurn { params, reply },
            ),
            // As `turn/start`: answered with the review's turn, which then
            // runs as the thread's turn.
            ClientRequest::ReviewStart { params, .. } => (
                params.thread_id.clone(),
                ThreadCommand::StartReview { params, reply },
            ),
            ClientRequest::TurnInterrupt { params, .. } => (
                params.thread_id.clone(),
                ThreadCommand::Interrupt { params, reply },
            ),
            ClientRequest::TurnSteer { params, .. } => (
                params.thread_id.clone(),
                ThreadCommand::Steer { params, reply },
            ),
            ClientRequest::ThreadSettingsUpdate { params, .. } => (
                params.thread_id.clone(),
                ThreadCommand::UpdateSettings { params, reply },
            ),
            // Answered at once; the compaction runs as a turn.
            ClientRequest::ThreadCompactStart { params, .. } => {
                (params.thread_id, ThreadCommand::Compact { reply })
            }
            ClientRequest::ThreadContextRead { params, .. } => {
                (params.thread_id, ThreadCommand::ReadContext { reply })
            }
            ClientRequest::ThreadRevert { params, .. } => (
                params.thread_id,
                ThreadCommand::Rewind {
                    before_turn_id: params.before_turn_id,
                    reply,
                },
            ),
            ClientRequest::ThreadHeldBackAnswer { params, .. } => (
                params.thread_id.clone(),
                ThreadCommand::HeldBack { params, reply },
            ),
            // The thread's task answers these, in order with its turns.
            ClientRequest::ThreadGoalSet { params, .. } => (
                params.thread_id.clone(),
                ThreadCommand::Goal {
                    request: GoalRequest::Set(params),
                    reply,
                },
            ),
            ClientRequest::ThreadGoalGet { params, .. } => (
                params.thread_id,
                ThreadCommand::Goal {
                    request: GoalRequest::Get,
                    reply,
                },
            ),
            ClientRequest::ThreadGoalClear { params, .. } => (
                params.thread_id,
                ThreadCommand::Goal {
                    request: GoalRequest::Clear,
                    reply,
                },
            ),
        };
        self.to_thread(&thread_id, command).await;
    }

    /// Hand `command` to thread `thread_id`, or refuse it.
    async fn to_thread(&self, thread_id: &str, command: ThreadCommand) {
        let threads = self.threads.lock().await;
        let Some(thread) = threads.get(thread_id) else {
            command.refuse(invalid(format!("no open thread {thread_id:?}")));
            return;
        };
        if let Err(mpsc::error::SendError(command)) = thread.send(command) {
            command.refuse(internal(format!("thread {thread_id} has stopped")));
        }
    }

    /// Give the tools of thread `id`, just opened, their way to what the host
    /// has: the Mac's own apps, the other threads and the scheduled jobs.
    fn connect_tools(&self, opened: &thread::OpenThread, id: &str) {
        let tools = &opened.handles.agent.tools;
        let me = || self.me.clone();
        tools.set_mac_apps(Arc::new(mac_apps::HostMacApps::new(me(), id.into())));
        // Its model reaches the other threads through the host, as this
        // thread may see them.
        let archive = thread_archive::HostArchive::new(me(), id.into());
        tools.set_thread_archive(Arc::new(archive));
        // And the scheduled jobs, where they run, and the way to write to
        // other threads.
        if self.context.jobs.is_some() {
            let sink = opened.task.sink();
            let keeper = job_keeper::HostJobs::new(me(), id.into(), &sink);
            tools.set_job_keeper(Arc::new(keeper));
            let post = thread_post::HostPost::new(me(), id.into(), &sink);
            tools.set_thread_post(Arc::new(post));
        }
    }

    /// The host's folder ([`koda_core::config::KodaConfig::koda_home`]):
    /// where its config file and database are, and so the skills and
    /// worktrees its threads use.
    fn koda_home(&self) -> Option<&Path> {
        self.context.config.koda_home.as_deref()
    }

    /// The endpoints the config file gives providers, as it is now; none if
    /// it can't be read, which starting a thread reports.
    fn saved_endpoints(
        &self,
    ) -> std::collections::BTreeMap<String, koda_protocol::config::ModelProviderConfigValue> {
        crate::config_file::load(&self.context.config_file)
            .map(|loaded| crate::config_file::values(&loaded).model_providers)
            .unwrap_or_default()
    }

    /// The agent an open thread runs.
    fn agent(&self, id: &str) -> Result<Arc<koda_core::agent::KodaAgent>, ErrorObject> {
        self.open_handles(id).map(|handles| handles.agent)
    }

    /// The threads whose background agents an earlier process cut off as
    /// it stopped ([`crate::thread::carry_over`]): not archived and not a
    /// side chat (as Codex restores only persistent root threads), and with
    /// an agent to take up. A record of commands alone waits for the
    /// thread to be opened.
    async fn interrupted_threads(&self) -> Vec<String> {
        use koda_state::thread_store::{INTERRUPTED_BACKGROUND_KEY, ThreadStore};
        let db = &self.context.db;
        let ids = match db.threads_with_metadata(INTERRUPTED_BACKGROUND_KEY).await {
            Ok(ids) => ids,
            Err(e) => {
                tracing::warn!("couldn't read the threads with interrupted background work: {e:#}");
                return Vec::new();
            }
        };
        let mut threads = Vec::new();
        for id in ids {
            let Ok(Some(stored)) = db.get_thread(&id).await else {
                continue;
            };
            if stored.archived_unix.is_some() || stored.ephemeral {
                continue;
            }
            if crate::thread::carry_over::peek(db, &id)
                .await
                .is_some_and(|record| record.has_agents())
            {
                threads.push(id);
            }
        }
        threads
    }

    /// Whether thread `id` is open here.
    fn is_open(&self, id: &str) -> bool {
        self.handles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(id)
    }

    /// The agent of the open thread that started sub-agent thread `id`,
    /// whose agents table has the run's mailbox and stop.
    async fn starter_of(&self, id: &str) -> Result<Arc<koda_core::agent::KodaAgent>, ErrorObject> {
        let parent = self.starter_id(id).await?;
        self.agent(&parent).map_err(|_| {
            invalid(format!(
                "sub-agent thread {id:?} isn't running: its parent isn't open"
            ))
        })
    }

    /// The thread that started sub-agent thread `id`.
    async fn starter_id(&self, id: &str) -> Result<String, ErrorObject> {
        use koda_state::thread_store::ThreadStore;
        self.context
            .db
            .get_thread(id)
            .await
            .map_err(|e| internal(format!("couldn't read thread {id}: {e:#}")))?
            .and_then(|thread| thread.parent_thread_id)
            .ok_or_else(|| invalid(format!("no open thread {id:?}")))
    }

    /// `turn/steer` to a sub-agent's thread: its run reads the message at its
    /// next step, as `SendMessage` reaches a background agent. Its turn's
    /// id is the one answered: a blocking run's is its call's.
    async fn steer_sub_agent(
        &self,
        params: koda_protocol::turn::TurnSteerParams,
    ) -> Result<koda_protocol::turn::TurnSteerResponse, ErrorObject> {
        use koda_core::tools::bg_agents::ThreadSteer;
        crate::thread::steerable_input(&params.input)?;
        let tools = &self.starter_of(&params.thread_id).await?.tools;
        // Shared with the sub-agent.
        let as_sent = params.input.clone();
        let steer = crate::thread::steer_of(tools.known_addresses(), params.input);
        let agents = tools.bg_registry.agents();
        match agents.steer_thread(&params.thread_id, steer) {
            ThreadSteer::Queued => {
                // What they tell it holds for its commands too.
                let starter = self.starter_id(&params.thread_id).await?;
                crate::thread::hear_words(
                    tools.reviews(),
                    &self.context.db,
                    &starter,
                    &as_sent,
                    String::new(),
                )
                .await;
                Ok(koda_protocol::turn::TurnSteerResponse {
                    turn_id: params.expected_turn_id,
                })
            }
            ThreadSteer::Backlog => Err(invalid(
                "the sub-agent holds as many messages as it takes; wait for it to read them",
            )),
            ThreadSteer::NotRunning => Err(invalid(format!(
                "no turn is running in sub-agent thread {:?}",
                params.thread_id
            ))),
        }
    }

    /// `turn/interrupt` to a sub-agent's thread: its run stops, and the
    /// turn that called a blocking one goes on with "stopped".
    async fn stop_sub_agent(
        &self,
        thread: &str,
    ) -> Result<koda_protocol::turn::TurnInterruptResponse, ErrorObject> {
        let agent = self.starter_of(thread).await?;
        if agent.tools.bg_registry.agents().stop_thread(thread) {
            Ok(koda_protocol::turn::TurnInterruptResponse {})
        } else {
            Err(invalid(format!(
                "no turn is running in sub-agent thread {thread:?}"
            )))
        }
    }

    fn open_handles(&self, id: &str) -> Result<crate::thread::ThreadHandles, ErrorObject> {
        self.handles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
            .ok_or_else(|| invalid(format!("no open thread {id:?}")))
    }

    async fn mcp_status(
        &self,
        params: koda_protocol::mcp::ListMcpServerStatusParams,
    ) -> Result<koda_protocol::mcp::ListMcpServerStatusResponse, ErrorObject> {
        let Some(id) = &params.thread_id else {
            let configured = crate::mcp::configured(&self.context.config_file)?;
            return Ok(crate::mcp::configured_status(configured, &params));
        };
        let mcp = self
            .handles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .map(|handles| handles.mcp.clone())
            .ok_or_else(|| invalid(format!("no open thread {id:?}")))?;
        Ok(match mcp {
            Some(mcp) => crate::mcp::thread_status(&mcp, &params).await,
            None => koda_protocol::mcp::ListMcpServerStatusResponse::default(),
        })
    }

    /// The store's query for `listing`, without a limit.
    fn listing_query(
        &self,
        listing: Listing<'_>,
    ) -> Result<koda_state::thread_store::ThreadListQuery, ErrorObject> {
        use koda_state::thread_store::{ThreadListQuery, source};
        let home = koda_config::runtime_env::get("HOME").map(PathBuf::from);
        let folder = |cwd: &str| {
            listed_folder(cwd, &self.context.project_root, home.as_deref())
                .to_string_lossy()
                .into_owned()
        };
        let project_roots = listing.cwd.map(|cwd| match cwd {
            ThreadListCwd::One(cwd) => vec![folder(cwd)],
            ThreadListCwd::Many(cwds) => cwds.iter().map(|cwd| folder(cwd)).collect(),
        });
        // Without any, the threads a person started, as Codex's
        // `thread/list` lists its interactive sources.
        let kinds = match listing.source_kinds {
            None | Some([]) => &[
                ThreadSourceKind::Cli,
                ThreadSourceKind::AppServer,
                ThreadSourceKind::Unknown,
            ][..],
            Some(kinds) => kinds,
        };
        let sources = kinds
            .iter()
            .filter_map(|kind| match kind {
                ThreadSourceKind::Cli => Some(source::CLI),
                ThreadSourceKind::Exec => Some(source::EXEC),
                ThreadSourceKind::AppServer => Some(source::APP_SERVER),
                ThreadSourceKind::SubAgent => Some(source::SUB_AGENT),
                ThreadSourceKind::Scheduled => Some(source::SCHEDULED),
                ThreadSourceKind::Unknown => None,
            })
            .map(str::to_string)
            .collect();
        let after = match listing.cursor {
            None => None,
            Some(cursor) => Some(
                serde_json::from_str::<ListCursor>(cursor)
                    .map(|cursor| (cursor.at, cursor.seq))
                    .map_err(|_| {
                        invalid(format!("not a cursor from {}: {cursor}", listing.method))
                    })?,
            ),
        };
        Ok(ThreadListQuery {
            project_roots,
            sources: Some(sources),
            unknown_source: kinds.contains(&ThreadSourceKind::Unknown),
            providers: None,
            archived: listing.archived.unwrap_or(false),
            search_term: None,
            by_updated: listing.sort_key == Some(ThreadSortKey::UpdatedAt),
            ascending: listing.sort_direction == Some(SortDirection::Asc),
            after,
            limit: 0,
            parent_thread_id: None,
            project_id: None,
        })
    }

    async fn list_threads(
        &self,
        params: ThreadListParams,
    ) -> Result<ThreadListResponse, ErrorObject> {
        use koda_state::thread_store::{ThreadListQuery, ThreadStore};
        let limit = i64::from(params.limit.unwrap_or(DEFAULT_LIST_LIMIT));
        let listed = self.listing_query(Listing {
            method: "thread/list",
            cwd: params.cwd.as_ref(),
            source_kinds: params.source_kinds.as_deref(),
            archived: params.archived,
            sort_key: params.sort_key,
            sort_direction: params.sort_direction,
            cursor: params.cursor.as_deref(),
        })?;
        // A thread's sub-agents are listed whatever their source, unless
        // `sourceKinds` narrows them, as Codex's `parentThreadId`.
        let children = params.parent_thread_id.is_some()
            && params.source_kinds.as_deref().is_none_or(<[_]>::is_empty);
        let query = ThreadListQuery {
            sources: if children {
                None
            } else {
                listed.sources.clone()
            },
            parent_thread_id: params.parent_thread_id.clone(),
            project_id: params.project_id,
            providers: params
                .model_providers
                .filter(|providers| !providers.is_empty()),
            search_term: params
                .search_term
                .as_deref()
                .map(str::trim)
                .filter(|term| !term.is_empty())
                .map(str::to_string),
            // One more than asked says whether there is another page.
            limit: limit + 1,
            ..listed
        };
        let mut stored = self
            .context
            .db
            .list_threads_page(&query)
            .await
            .map_err(|e| internal(format!("couldn't list threads: {e:#}")))?;
        let more = stored.len() as i64 > limit;
        stored.truncate(limit.max(0) as usize);
        // The next page goes on from this one's last thread.
        let next_cursor = stored.last().filter(|_| more).and_then(|last| {
            serde_json::to_string(&ListCursor::after(last, query.by_updated)).ok()
        });
        Ok(ThreadListResponse {
            data: stored
                .iter()
                .map(|stored| self.with_status(thread::describe(stored)))
                .collect(),
            next_cursor,
        })
    }

    /// `thread/search`: the threads that say `searchTerm`, in
    /// `thread/list`'s order, each with its first match, as Codex's
    /// `thread/search`. A scan, as Codex's is: the store gives the threads
    /// that may hold the term, in order, and each is read until the page is
    /// full. Where no thread has the term as written the search loosens
    /// it ([`crate::thread_search`]), which Codex's doesn't.
    async fn search_threads(
        &self,
        params: ThreadSearchParams,
    ) -> Result<ThreadSearchResponse, ErrorObject> {
        use koda_state::thread_store::ThreadListQuery;
        let term = params.search_term.trim();
        if term.is_empty() {
            return Err(invalid("thread/search requires a non-empty searchTerm"));
        }
        if term.chars().count() > MAX_SEARCH_TERM {
            return Err(invalid(format!(
                "thread/search takes a searchTerm of at most {MAX_SEARCH_TERM} characters"
            )));
        }
        let limit = params
            .limit
            .unwrap_or(DEFAULT_SEARCH_LIMIT)
            .clamp(1, MAX_SEARCH_LIMIT) as usize;
        let query = ThreadListQuery {
            limit: SEARCH_SCAN_PAGE,
            ..self.listing_query(Listing {
                method: "thread/search",
                cwd: params.cwd.as_ref(),
                source_kinds: params.source_kinds.as_deref(),
                archived: params.archived,
                sort_key: params.sort_key,
                sort_direction: params.sort_direction,
                cursor: params.cursor.as_deref(),
            })?
        };
        let search = crate::thread_search::Query::new(term);
        // A page after the first goes on in the first one's tier.
        let continued = match params.cursor.as_deref() {
            None => None,
            Some(cursor) => Some(
                serde_json::from_str::<SearchCursor>(cursor)
                    .ok()
                    .and_then(|cursor| SEARCH_TIERS.get(cursor.tier).copied())
                    .filter(|tier| search.has(*tier))
                    .ok_or_else(|| {
                        invalid(format!(
                            "not a cursor from thread/search for this searchTerm: {cursor}"
                        ))
                    })?,
            ),
        };
        // What open threads have said so far is searched too.
        self.store_open_threads(None).await;

        let by_updated = query.by_updated;
        let tool_output = params.include_tool_output;
        let (tier, scanned) = match continued {
            Some(tier) => {
                let (tiers, mut seen) = ([tier], Seen::of(vec![tier]));
                let scan =
                    self.scan_threads(query, &search, &tiers, tool_output, limit, None, &mut seen);
                (tier, scan.await?.pop().unwrap_or_default())
            }
            None => {
                self.search_by_tier(vec![query], &search, tool_output, limit, None)
                    .await?
            }
        };
        // The next page goes on from this one's last thread.
        let next_cursor = scanned
            .found
            .last()
            .filter(|_| scanned.more)
            .and_then(|(last, _)| {
                serde_json::to_string(&SearchCursor {
                    end: ListCursor::after(last, by_updated),
                    tier: SEARCH_TIERS.iter().position(|t| *t == tier).unwrap_or(0),
                })
                .ok()
            });
        Ok(ThreadSearchResponse {
            data: scanned
                .found
                .into_iter()
                .map(|(stored, found)| ThreadSearchResult {
                    thread: self.with_status(thread::describe(&stored)),
                    snippet: found.snippet,
                    turn_id: Some(found.turn_id),
                    item_id: Some(found.item_id),
                    matched: found.matched,
                })
                .collect(),
            next_cursor,
        })
    }

    /// A search's first page over the threads of `listings`: the threads
    /// that have `search` as written, or, when none of any listing has,
    /// those that match by the first of its looser tiers that any does
    /// ([`crate::thread_search`]), with that tier; `limit` at most from
    /// each listing. With nothing found, the loosest tier tried.
    ///
    /// What it costs is bounded. The first scan is the one for the exact
    /// text, as it was before there were tiers, and the others run only
    /// when it found nothing in any listing: one for the tiers that want
    /// the query's words in one row, over the threads that hold them in
    /// one item, and one for the words spread over a thread, which stops
    /// at its page. Before those, the store is asked whether any thread
    /// holds every word at all, so a search nothing can match ends there.
    /// No thread is read twice ([`Seen`]).
    async fn search_by_tier(
        &self,
        listings: Vec<koda_state::thread_store::ThreadListQuery>,
        search: &crate::thread_search::Query,
        tool_output: bool,
        limit: usize,
        viewer: Option<&thread_archive::Viewer<'_>>,
    ) -> Result<(MatchTier, Scanned), ErrorObject> {
        use koda_state::thread_store::{ThreadListQuery, ThreadStore};
        let fallbacks = search.fallbacks();
        let mut seen = Seen::of([&[MatchTier::Exact][..], fallbacks].concat());
        let mut scans = vec![&[MatchTier::Exact][..]];
        scans.extend(search.fallback_scans());
        for (nth, tiers) in scans.iter().enumerate() {
            // Before the looser tiers, when the last of them is a scan of
            // its own: with no thread that holds every word, neither it
            // nor the scan before it can find one.
            if nth == 1 && scans.len() > 2 {
                let (terms, within) = search.narrowing(fallbacks);
                let mut any = false;
                for listing in &listings {
                    let one = ThreadListQuery {
                        limit: 1,
                        ..listing.clone()
                    };
                    let page = self.context.db.search_candidates_page(&one, &terms, within);
                    any |= !page
                        .await
                        .map_err(|e| internal(format!("couldn't search threads: {e:#}")))?
                        .is_empty();
                }
                if !any {
                    break;
                }
            }
            let mut by_tier: Vec<Scanned> = tiers.iter().map(|_| Scanned::default()).collect();
            for listing in &listings {
                let scan = self.scan_threads(
                    listing.clone(),
                    search,
                    tiers,
                    tool_output,
                    limit,
                    viewer,
                    &mut seen,
                );
                for (all, one) in by_tier.iter_mut().zip(scan.await?) {
                    all.more |= one.more;
                    all.found.extend(one.found);
                }
            }
            if let Some(decided) = by_tier.iter().position(|tier| !tier.found.is_empty()) {
                return Ok((tiers[decided], by_tier.swap_remove(decided)));
            }
        }
        let loosest = fallbacks.last().copied().unwrap_or(MatchTier::Exact);
        Ok((loosest, Scanned::default()))
    }

    /// The threads among `query`'s that match `search` by one of `tiers`,
    /// in its order: one answer for each tier, with the threads whose
    /// first tier it is, `limit` at most, each with its first match. This
    /// is the scan under `thread/search` and under the model's
    /// `SearchThreads`. The store gives the threads that may match, a
    /// page at a time, and each is read unless `seen` has it.
    ///
    /// Only the first tier that has any thread matters to a search, so
    /// the scan ends when the first of `tiers` has `limit` threads and
    /// one more; until then it goes on to the store's last candidate, to
    /// know that the first has none.
    ///
    /// With a `viewer`, the search is a thread's model's: only the
    /// threads it may see, and a fork's first match is looked for after
    /// what it copied ([`Self::copied_rows`]).
    #[allow(clippy::too_many_arguments)] // one scan's whole description
    async fn scan_threads(
        &self,
        mut query: koda_state::thread_store::ThreadListQuery,
        search: &crate::thread_search::Query,
        tiers: &[MatchTier],
        tool_output: bool,
        limit: usize,
        viewer: Option<&thread_archive::Viewer<'_>>,
        seen: &mut Seen,
    ) -> Result<Vec<Scanned>, ErrorObject> {
        use koda_state::thread_store::ThreadStore;
        let db = &self.context.db;
        let (terms, within) = search.narrowing(tiers);
        let mut scanned: Vec<Scanned> = tiers.iter().map(|_| Scanned::default()).collect();
        'scan: loop {
            let candidates = db
                .search_candidates_page(&query, &terms, within)
                .await
                .map_err(|e| internal(format!("couldn't search threads: {e:#}")))?;
            let full = candidates.len() as i64 >= query.limit;
            // A short page was the store's last.
            let after = candidates
                .last()
                .filter(|_| full)
                .map(|end| ListCursor::after(end, query.by_updated));
            for stored in candidates {
                if viewer.is_some_and(|viewer| !viewer.covers(&stored)) {
                    continue;
                }
                let matched = match seen.threads.get(&stored.id) {
                    Some(matched) => matched.clone(),
                    None => {
                        let turns = crate::history::turns(db, &stored.id, false)
                            .await
                            .map_err(history_error)?;
                        let rows = crate::thread_text::rows(&turns);
                        let copied = match viewer {
                            Some(viewer) => self.copied_rows(viewer, &stored, &rows).await?,
                            None => 0,
                        };
                        let matched = crate::thread_search::first_match(
                            &rows[copied..],
                            search,
                            &seen.tiers,
                            tool_output,
                        );
                        seen.threads.insert(stored.id.clone(), matched.clone());
                        matched
                    }
                };
                let Some((tier, found)) = matched else {
                    continue;
                };
                let Some(at) = tiers.iter().position(|of| *of == tier) else {
                    continue;
                };
                let matching = &mut scanned[at];
                if matching.found.len() < limit {
                    matching.found.push((stored, found));
                    continue;
                }
                matching.more = true;
                if at == 0 {
                    break 'scan;
                }
            }
            match after {
                Some(end) => query.after = Some((end.at, end.seq)),
                None => break,
            }
        }
        Ok(scanned)
    }

    /// Have every open thread store the turns it has sent so far, so a
    /// read of the store that follows sees them; all but thread `except`,
    /// when the read is that thread's own and leaves it out.
    async fn store_open_threads(&self, except: Option<&str>) {
        let open: Vec<OpenThread> = self
            .threads
            .lock()
            .await
            .iter()
            .filter(|(id, _)| Some(id.as_str()) != except)
            .map(|(_, thread)| thread.clone())
            .collect();
        let mut stored = Vec::new();
        for thread in open {
            let (done, flushed) = oneshot::channel();
            if thread.send(ThreadCommand::FlushHistory { done }).is_ok() {
                stored.push(flushed);
            }
        }
        for flushed in stored {
            let _ = flushed.await;
        }
    }

    /// Whether thread `id` is open here, having stored what it has sent so
    /// far, and its latest turn as it stands when it is.
    async fn settle(&self, id: &str) -> (bool, Option<crate::live_turn::LiveTurn>) {
        let Some(commands) = self.threads.lock().await.get(id).cloned() else {
            return (false, None);
        };
        let (done, stored) = oneshot::channel();
        if commands
            .send(crate::thread::ThreadCommand::FlushHistory { done })
            .is_err()
        {
            return (true, None);
        }
        (true, stored.await.ok().flatten())
    }

    /// Thread `id`'s turns as its clients were told of them. An open
    /// thread's last turn may still be running, with items not stored yet
    /// or still open: laid over the stored turns as a join gets them, as
    /// Codex's `thread/read` merges a thread's active turn.
    async fn thread_turns(&self, id: &str) -> Result<Vec<koda_protocol::turn::Turn>, ErrorObject> {
        let (open, mut live) = self.settle(id).await;
        // A sub-agent's thread isn't open here, but its run's turn may
        // still be going on in the thread that started it: laid over the
        // stored turns the same way, with the items still open, so a
        // client that comes to a running sub-agent late has its turn so
        // far and follows the rest live. Neither Codex nor Claude Code
        // replays a child's history to a late client; Codex's TUI reads a
        // child thread with `thread/read`, which is what this serves.
        let running = open
            || self
                .starter_of(id)
                .await
                .is_ok_and(|agent| agent.tools.bg_registry.agents().thread_running(id));
        if running && !open {
            live = self.child_turn(id).await;
        }
        let mut turns = crate::history::turns(&self.context.db, id, running)
            .await
            .map_err(history_error)?;
        if let Some(live) = live {
            live.over(&mut turns);
        }
        Ok(turns)
    }

    /// The turn of sub-agent thread `id`'s run going on in the open
    /// thread that started it, once what it has sent is stored.
    async fn child_turn(&self, id: &str) -> Option<crate::live_turn::LiveTurn> {
        use koda_state::thread_store::ThreadStore;
        let parent = self
            .context
            .db
            .get_thread(id)
            .await
            .ok()
            .flatten()?
            .parent_thread_id?;
        let commands = self.threads.lock().await.get(&parent).cloned()?;
        let (done, turn) = oneshot::channel();
        commands
            .send(crate::thread::ThreadCommand::ChildTurn {
                child: id.to_string(),
                done,
            })
            .ok()?;
        turn.await.ok().flatten()
    }

    /// `thread/read`: a stored thread as `thread/list` gives it, with its
    /// turns when asked, as Codex's `thread/read`.
    async fn read_thread(
        &self,
        params: koda_protocol::thread::ThreadReadParams,
    ) -> Result<koda_protocol::thread::ThreadReadResponse, ErrorObject> {
        use koda_state::thread_store::ThreadStore;
        let stored = self
            .context
            .db
            .get_thread(&params.thread_id)
            .await
            .map_err(|e| internal(format!("couldn't read the thread: {e:#}")))?
            .ok_or_else(|| {
                ErrorObject::new(
                    koda_protocol::rpc::codes::INVALID_PARAMS,
                    format!("no thread {:?}", params.thread_id),
                )
            })?;
        let mut thread = self.with_status(thread::describe(&stored));
        if params.include_turns {
            thread.turns = self.thread_turns(&thread.id).await?;
        }
        Ok(koda_protocol::thread::ThreadReadResponse { thread })
    }

    /// `thread/turns/list`: a page of a thread's turns, as Codex's
    /// `thread/turns/list`. It reads them all and pages in memory, as Codex
    /// does from its rollout file.
    async fn list_turns(
        &self,
        params: koda_protocol::thread::ThreadTurnsListParams,
    ) -> Result<koda_protocol::thread::ThreadTurnsListResponse, ErrorObject> {
        use koda_state::thread_store::ThreadStore;
        let exists = self
            .context
            .db
            .get_thread(&params.thread_id)
            .await
            .map_err(|e| internal(format!("couldn't read the thread: {e:#}")))?
            .is_some();
        if !exists {
            return Err(ErrorObject::new(
                koda_protocol::rpc::codes::INVALID_PARAMS,
                format!("no thread {:?}", params.thread_id),
            ));
        }
        let turns = self.thread_turns(&params.thread_id).await?;
        crate::history::page(
            turns,
            params.cursor.as_deref(),
            params.limit,
            params.sort_direction.unwrap_or(SortDirection::Desc),
        )
    }

    /// `thread/fork`: copy the stored thread into a new one named "Fork
    /// of" its name, then open the copy as `thread/resume` opens one, as
    /// Codex's `thread/fork` does. An open source first stores what it has
    /// sent, so the copy has everything its client has been told. The copy
    /// belongs to the folder it opens in: `cwd`, or the source's.
    async fn fork_thread(
        &self,
        params: koda_protocol::thread::ThreadForkParams,
        origin: koda_state::thread_store::ThreadOrigin,
    ) -> Result<koda_protocol::thread::ThreadForkResponse, ErrorObject> {
        use koda_state::thread_store::ThreadStore;
        let source = self
            .context
            .db
            .get_thread(&params.thread_id)
            .await
            .map_err(|e| internal(format!("couldn't read the thread: {e:#}")))?
            .ok_or_else(|| invalid(format!("no thread {:?}", params.thread_id)))?;
        self.settle(&source.id).await;
        // The copy belongs to the folder it opens in: the one asked for, or
        // else the source's own, as Codex's `thread/fork` takes the source
        // thread's cwd and `thread/resume` the thread's. The desktop app
        // forks and opens side chats by id alone, on a server started in
        // the user's home, so the host's folder would put the copy there,
        // with another folder's instructions and file tools. A worktree
        // thread's copy works in the same worktree, its recorded folder,
        // as Codex's fork shares its source's checkout; archiving either
        // leaves the worktree to the other ([`Self::archive_thread`]). A
        // source too old to record a folder opens in the host's, as resume
        // does.
        let root = match params.cwd {
            Some(cwd) => thread_folder(&cwd)?,
            None => match recorded_folder(&source.id, source.project_root.clone())? {
                Some(folder) => thread_folder(&folder)?,
                None => self.context.project_root.clone(),
            },
        };
        let name = fork_name(source.title.as_deref().or(source.preview.as_deref()));
        let id = self
            .context
            .db
            .fork_thread(&source.id, &name, &root, &origin)
            .await
            .map_err(|e| internal(format!("couldn't fork the thread: {e:#}")))?;
        let started = self
            .start_thread(
                Some(id.clone()),
                ThreadStartParams {
                    approval_policy: params.approval_policy,
                    model_provider: params.model_provider,
                    base_url: params.base_url,
                    model: params.model,
                    cwd: Some(root.display().to_string()),
                    config: params.config,
                    ..Default::default()
                },
                origin,
            )
            .await;
        match started {
            Ok(started) => Ok(koda_protocol::thread::ThreadForkResponse {
                thread: started.thread,
            }),
            Err(e) => {
                // A copy that can't open is no use to anyone.
                let _ = self.context.db.delete_thread(&id).await;
                Err(e)
            }
        }
    }

    /// `thread/name/set`: store the name, and tell an open thread its
    /// first prompt no longer titles it.
    async fn set_name(
        &self,
        params: koda_protocol::thread::ThreadNameSetParams,
    ) -> Result<koda_protocol::thread::ThreadNameSetResponse, ErrorObject> {
        use koda_state::thread_store::ThreadStore;
        let name = params.name.trim().to_string();
        if name.is_empty() {
            return Err(invalid("a thread's name can't be empty".to_string()));
        }
        if name.chars().count() > MAX_THREAD_NAME {
            return Err(invalid(format!(
                "a thread's name is at most {MAX_THREAD_NAME} characters"
            )));
        }
        let id = params.thread_id;
        let stored = self
            .context
            .db
            .get_thread(&id)
            .await
            .map_err(|e| internal(format!("couldn't read the thread: {e:#}")))?;
        if stored.is_none() {
            return Err(invalid(format!("no thread {id:?}")));
        }
        // An open thread stores it on its own task, after what is queued.
        let open = {
            let threads = self.threads.lock().await;
            threads.get(&id).map(|thread| {
                let (done, stored) = oneshot::channel();
                let sent = thread.send(ThreadCommand::Named {
                    name: name.clone(),
                    done,
                });
                (sent.is_ok(), stored)
            })
        };
        let stored = match open {
            Some((true, stored)) => stored
                .await
                .unwrap_or_else(|_| Err("the thread stopped".to_string())),
            _ => {
                // Not while another process writes it, as Codex takes the
                // writer lock to change a thread's stored name.
                let _writer = thread::take_writer(&self.context.db, &id).await?;
                self.context
                    .db
                    .set_thread_title(&id, &name)
                    .await
                    .map_err(|e| format!("{e:#}"))
            }
        };
        stored.map_err(|e| internal(format!("couldn't name the thread: {e}")))?;
        let _ = self.context.events.send(Outgoing::Notification(
            ServerNotification::ThreadNameUpdated(
                koda_protocol::thread::ThreadNameUpdatedNotification {
                    thread_id: id,
                    thread_name: name,
                },
            ),
        ));
        Ok(koda_protocol::thread::ThreadNameSetResponse {})
    }

    /// `thread/metadata/update`: put the thread in a project, or take it out.
    async fn update_metadata(
        &self,
        params: koda_protocol::thread::ThreadMetadataUpdateParams,
    ) -> Result<koda_protocol::thread::ThreadMetadataUpdateResponse, ErrorObject> {
        let id = params.thread_id;
        self.stored(&id).await?;
        if let Some(project) = params.project_id {
            let project = Some(project).filter(|project| !project.is_empty());
            if let Some(project) = &project {
                crate::projects::read(&self.context.db, project).await?;
            }
            let changed = self
                .context
                .db
                .set_thread_project(&id, project.as_deref())
                .await
                .map_err(|e| internal(format!("couldn't change the thread's project: {e:#}")))?;
            if changed {
                self.tell_of_threads(vec![id.clone()], project);
            }
        }
        let stored = self.stored(&id).await?;
        Ok(koda_protocol::thread::ThreadMetadataUpdateResponse {
            thread: self.with_status(thread::describe(&stored)),
        })
    }

    /// `project/create`, and tell every client.
    async fn create_project(
        &self,
        params: wire::ProjectCreateParams,
    ) -> Result<wire::ProjectCreateResponse, ErrorObject> {
        let project = crate::projects::create(&self.context.db, params).await?;
        self.tell_of_project(&project.id, wire::ProjectChangeType::Created);
        Ok(wire::ProjectCreateResponse { project })
    }

    /// `project/update`, and tell every client of a change.
    async fn update_project(
        &self,
        params: wire::ProjectUpdateParams,
    ) -> Result<wire::ProjectUpdateResponse, ErrorObject> {
        let (project, changed) = crate::projects::update(&self.context.db, params).await?;
        if changed {
            self.tell_of_project(&project.id, wire::ProjectChangeType::Updated);
        }
        Ok(wire::ProjectUpdateResponse { project })
    }

    /// `project/move`, and tell every client of a change.
    async fn move_project(
        &self,
        params: wire::ProjectMoveParams,
    ) -> Result<wire::ProjectMoveResponse, ErrorObject> {
        let before = params.before_project_id.as_deref();
        if crate::projects::reorder(&self.context.db, &params.project_id, before).await? {
            self.tell_of_project(&params.project_id, wire::ProjectChangeType::Updated);
        }
        Ok(wire::ProjectMoveResponse {})
    }

    /// `project/delete`, and tell every client, of its threads too.
    async fn delete_project(&self, id: &str) -> Result<wire::ProjectDeleteResponse, ErrorObject> {
        let threads = crate::projects::delete(&self.context.db, id).await?;
        self.tell_of_project(id, wire::ProjectChangeType::Deleted);
        self.tell_of_threads(threads, None);
        Ok(wire::ProjectDeleteResponse {})
    }

    fn tell_of_project(&self, id: &str, change_type: wire::ProjectChangeType) {
        let changed = ServerNotification::ProjectChanged(wire::ProjectChangedNotification {
            project_id: id.to_string(),
            change_type,
        });
        let _ = self.context.events.send(Outgoing::Notification(changed));
    }

    /// Tell every client that `threads` are in `project` now.
    fn tell_of_threads(&self, threads: Vec<String>, project: Option<String>) {
        for thread_id in threads {
            let moved =
                ServerNotification::ThreadProjectUpdated(wire::ThreadProjectUpdatedNotification {
                    thread_id,
                    project_id: project.clone(),
                });
            let _ = self.context.events.send(Outgoing::Notification(moved));
        }
    }

    /// Close thread `id` if it is open here, before it is deleted or
    /// archived, as Codex shuts a loaded thread down first: its running
    /// turn stops, which withdraws the requests still waiting in it
    /// (`serverRequest/resolved`), and its task ends.
    async fn close_for_removal(&self, id: &str) {
        let open = self.threads.lock().await.remove(id);
        if let Some(thread) = open {
            self.handles
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(id);
            let (done, stopped) = oneshot::channel();
            let _ = thread.send(ThreadCommand::Shutdown {
                done: Some(done),
                carry_over: false,
            });
            // Dropped once the thread's turn has stopped and said so. One
            // that takes too long is cut off, so its turn's end is still
            // said before the thread is said to be closed.
            if tokio::time::timeout(THREAD_STOP, stopped).await.is_err() {
                tracing::warn!("thread {id} didn't stop in time; cutting its turn off");
                thread.cut_off().await;
            }
            self.closed(id);
        }
    }

    /// Answer `reply` with what `done` gives, then tell every client of
    /// each thread it names with `notice`, as Codex answers
    /// `thread/archive` before its `thread/archived`s.
    fn answer_then_tell<T: serde::Serialize>(
        &self,
        reply: oneshot::Sender<Answer>,
        done: Result<(T, Vec<String>), ErrorObject>,
        notice: impl Fn(String) -> ServerNotification,
    ) {
        let (answer, threads) = match done {
            Ok((answer, threads)) => (to_json(answer), threads),
            Err(e) => (Err(e), Vec::new()),
        };
        let _ = reply.send(answer);
        for thread_id in threads {
            let _ = self
                .context
                .events
                .send(Outgoing::Notification(notice(thread_id)));
        }
    }

    /// Tell every client that `threads` were archived, and pause the jobs that
    /// come back to them. Told first: a client that was answered can open the
    /// thread again at once, and the news mustn't close that one.
    async fn tell_archived(&self, threads: Vec<String>) {
        for thread_id in &threads {
            let archived = ThreadArchivedNotification {
                thread_id: thread_id.clone(),
            };
            let archived = ServerNotification::ThreadArchived(archived);
            let _ = self.context.events.send(Outgoing::Notification(archived));
        }
        for thread_id in &threads {
            self.pause_jobs_of(thread_id, "Its thread was archived.")
                .await;
        }
    }

    /// Pause the jobs that come back to thread `thread_id`, which they can't
    /// any more.
    async fn pause_jobs_of(&self, thread_id: &str, because: &str) {
        let _in_order = self.job_changes.lock().await;
        for job in crate::jobs::pause_of(&self.context.db, thread_id, because).await {
            let _ =
                self.context
                    .events
                    .send(Outgoing::Notification(ServerNotification::JobUpdated(
                        koda_protocol::job::JobUpdatedNotification { job },
                    )));
        }
    }

    /// `job/create`, and tell every client. `made_in` is the thread whose model
    /// makes it and the endpoint of its provider.
    async fn create_job(
        &self,
        params: koda_protocol::job::JobCreateParams,
        made_in: Option<(String, String)>,
    ) -> Result<koda_protocol::job::JobCreateResponse, ErrorObject> {
        let folder = thread_folder(&params.cwd)?;
        if let Some(thread_id) = &params.thread_id {
            let stored = self.stored(thread_id).await?;
            if stored.archived_unix.is_some()
                || stored.ephemeral
                || stored.parent_thread_id.is_some()
            {
                return Err(invalid("a job can't come back to that thread"));
            }
        }
        let _in_order = self.job_changes.lock().await;
        let made = crate::jobs::create(&self.context.db, params, &folder, made_in).await?;
        self.tell_of_job(&made.job);
        Ok(made)
    }

    /// `job/update`, and tell every client.
    async fn update_job(
        &self,
        mut params: koda_protocol::job::JobUpdateParams,
    ) -> Result<koda_protocol::job::JobUpdateResponse, ErrorObject> {
        if let Some(with) = &mut params.runs_with {
            with.cwd = thread_folder(&with.cwd)?.to_string_lossy().into_owned();
        }
        let _in_order = self.job_changes.lock().await;
        let updated = crate::jobs::update(&self.context.db, params).await?;
        self.tell_of_job(&updated.job);
        Ok(updated)
    }

    /// `job/delete`, and tell every client. Its runs' threads are put away with
    /// it, as Claude Code archives a deleted task's: they can be brought back.
    /// Not `but`, the thread that asks, whose turn goes on.
    async fn remove_job(
        &self,
        id: &str,
        but: Option<&str>,
    ) -> Result<koda_protocol::job::JobDeleteResponse, ErrorObject> {
        let in_order = self.job_changes.lock().await;
        let threads = self.delete_job(id).await?;
        drop(in_order);
        let deleted = threads.is_some();
        self.archive_runs(threads, but).await;
        Ok(koda_protocol::job::JobDeleteResponse { deleted })
    }

    /// Delete job `id` and tell every client, while the caller holds
    /// `job_changes`: the threads of its runs, `None` when there was no such job.
    async fn delete_job(&self, id: &str) -> Result<Option<Vec<String>>, ErrorObject> {
        let threads = crate::jobs::delete(&self.context.db, id).await?;
        if threads.is_some() {
            let gone = koda_protocol::job::JobDeletedNotification { job_id: id.into() };
            let gone = ServerNotification::JobDeleted(gone);
            let _ = self.context.events.send(Outgoing::Notification(gone));
        }
        Ok(threads)
    }

    /// Put away the threads of a removed job's runs, all but `but`.
    async fn archive_runs(&self, threads: Option<Vec<String>>, but: Option<&str>) {
        for thread_id in threads.into_iter().flatten() {
            if Some(thread_id.as_str()) != but
                && let Ok((_, archived)) = self.archive_thread(thread_id, false).await
            {
                self.tell_archived(archived).await;
            }
        }
    }

    /// `job/undo`, and tell every client.
    async fn undo_job(
        &self,
        params: koda_protocol::job::JobUndoParams,
    ) -> Result<koda_protocol::job::JobUndoResponse, ErrorObject> {
        use koda_protocol::job::{JobChange, JobUndoResponse};
        let (db, thread_id, item_id) = (&self.context.db, &params.thread_id, &params.item_id);
        // From reading the record until it is gone: two clients that take the
        // same removal back at once mustn't make two jobs.
        let in_order = self.job_changes.lock().await;
        let kept = crate::jobs::kept_change(db, thread_id, item_id).await?;
        let JobChange { before, after } = kept.change;
        let (job, threads) = match before {
            None => {
                let made = after.map(|job| job.id).unwrap_or_default();
                (None, self.delete_job(&made).await?)
            }
            Some(before) => {
                let back = crate::jobs::put_back(db, before, after, kept.base_url).await?;
                self.tell_of_job(&back);
                (Some(back), None)
            }
        };
        crate::jobs::forget_change(db, thread_id, item_id).await;
        drop(in_order);
        self.archive_runs(threads, Some(thread_id)).await;
        Ok(JobUndoResponse { job })
    }

    fn tell_of_job(&self, job: &koda_protocol::job::Job) {
        let told = koda_protocol::job::JobUpdatedNotification { job: job.clone() };
        let _ = self
            .context
            .events
            .send(Outgoing::Notification(ServerNotification::JobUpdated(told)));
    }

    /// Stored thread `id`, for `thread/archive` and `thread/unarchive`.
    async fn stored(&self, id: &str) -> Result<koda_state::thread_store::ThreadInfo, ErrorObject> {
        use koda_state::thread_store::ThreadStore;
        self.context
            .db
            .get_thread(id)
            .await
            .map_err(|e| internal(format!("couldn't read the thread: {e:#}")))?
            .ok_or_else(|| invalid(format!("no thread {id:?}")))
    }

    /// `thread/resume` of an archived thread is refused, in Codex's
    /// words for `thread/resume`. A thread that isn't stored is left to
    /// the open, which says so.
    async fn refuse_archived(&self, id: &str) -> Result<(), ErrorObject> {
        use koda_state::thread_store::ThreadStore;
        let stored = self
            .context
            .db
            .get_thread(id)
            .await
            .map_err(|e| internal(format!("couldn't read the thread: {e:#}")))?;
        if stored.is_some_and(|stored| stored.archived_unix.is_some()) {
            return Err(invalid(format!(
                "thread {id} is archived. Run `koda unarchive {id}` to unarchive it first."
            )));
        }
        Ok(())
    }

    /// Refuse to open sub-agent thread `id` as a thread of its own while
    /// the thread that started it is open: that thread's agents table
    /// runs the sub-agent on it, now or when the model messages it again,
    /// and opening it would put a second engine on the same history
    /// (neither seeing the other's turns, both writing) while every
    /// message of it went to the parent's clients, not the client that
    /// opened it. Its turns are read with `thread/read`, and a running
    /// one takes text with `turn/steer`, as Claude Code continues a
    /// sub-agent only through the agent that started it. Once the parent
    /// has closed, it opens as any stored thread does.
    async fn refuse_sub_agent(&self, id: &str) -> Result<(), ErrorObject> {
        use koda_state::thread_store::ThreadStore;
        let parent = self
            .context
            .db
            .get_thread(id)
            .await
            .map_err(|e| internal(format!("couldn't read the thread: {e:#}")))?
            .and_then(|stored| stored.parent_thread_id);
        match parent {
            Some(parent) if self.threads.lock().await.contains_key(&parent) => {
                Err(invalid(format!(
                    "thread {id} is a sub-agent's, run by thread {parent}, which is open: \
                     read it with thread/read, and steer a run of it with turn/steer"
                )))
            }
            _ => Ok(()),
        }
    }

    /// `thread/archive`: archive thread `id` and the threads of the
    /// sub-agents it ran, as Codex's `thread/archive` does. One that is
    /// open is closed first, whatever it is doing: its running turn stops
    /// and its waiting requests are withdrawn. Returns the threads
    /// archived, for their `thread/archived`.
    async fn archive_thread(
        &self,
        id: String,
        discard_worktree_changes: bool,
    ) -> Result<(ThreadArchiveResponse, Vec<String>), ErrorObject> {
        use koda_state::thread_store::ThreadStore;
        let already = || invalid(format!("thread {id} is archived"));
        let stored = self.stored(&id).await?;
        if stored.archived_unix.is_some() {
            return Err(already());
        }
        // Its own worktree goes with it, as Claude Code's desktop app
        // deletes an archived thread's: at once when nothing in it would
        // be lost, else only when the client says to discard it. Checked
        // before the thread closes, so a refused archive leaves its turn
        // running. A worktree another thread goes on working in (a fork
        // made by id opens in its source's folder) stays, as Claude Code
        // keeps a worktree another thread is still in even when told to
        // remove it: its work, uncommitted or not, is that thread's too,
        // so nothing is checked or lost.
        let worktree = self.own_worktree(&id, stored.project_root.as_deref()).await;
        let shared = self.worktree_shared(&id, worktree.as_ref()).await?;
        if let Some(worktree) = &worktree
            && !shared
            && !discard_worktree_changes
        {
            refuse_unkept_work(&id, worktree).await?;
        }
        self.close_for_removal(&id).await;
        if let Some(worktree) = &worktree
            && !shared
        {
            self.close_side_chats_in(worktree).await;
        }
        // Not while another process writes it, as Codex's `thread/archive`
        // takes the thread's writer lock.
        let _writer = thread::take_writer(&self.context.db, &id).await?;
        // And again now that nothing runs in it: a turn still writing when
        // first checked may have changed or committed something since, and
        // a fork may have opened in it. The thread stays closed,
        // unarchived, if this refuses.
        let shared = self.worktree_shared(&id, worktree.as_ref()).await?;
        if let Some(worktree) = &worktree
            && !shared
            && !discard_worktree_changes
        {
            refuse_unkept_work(&id, worktree).await?;
        }
        let archived = self
            .context
            .db
            .archive_thread(&id)
            .await
            .map_err(|e| internal(format!("couldn't archive the thread: {e:#}")))?;
        // Another client archived it meanwhile.
        if archived.is_empty() {
            return Err(already());
        }
        // A sub-agent's thread a client had opened by its id.
        for descendant in archived.iter().skip(1) {
            self.close_for_removal(descendant).await;
        }
        if let Some(worktree) = worktree {
            // Looked at once more as it goes: a thread that opened in it
            // since is left its folder.
            match self.others_in_worktree(&id, &worktree).await {
                Ok(others) if others.is_empty() && !shared => {
                    self.close_side_chats_in(&worktree).await;
                    self.remove_worktree(&id, worktree, discard_worktree_changes)
                        .await;
                }
                Ok(others) => self.hand_over_worktree(&id, &worktree, &others).await,
                Err(e) => tracing::warn!(
                    "kept worktree {}: couldn't tell who works in it: {}",
                    worktree.root.display(),
                    e.message
                ),
            }
        }
        Ok((ThreadArchiveResponse {}, archived))
    }

    /// The threads other than `id` that go on working in `worktree`,
    /// newest first: recorded in its checkout or a folder inside it, not
    /// archived, and neither a sub-agent's (it goes with its parent) nor a
    /// side chat or review (ephemeral: never archived, so it can't hold a
    /// worktree; [`Self::close_side_chats_in`]).
    async fn others_in_worktree(
        &self,
        id: &str,
        worktree: &koda_git::worktree::ManagedWorktree,
    ) -> Result<Vec<koda_state::thread_store::ThreadInfo>, ErrorObject> {
        use koda_state::thread_store::ThreadStore;
        let mut others: Vec<_> = self
            .context
            .db
            .threads_in_folder(&worktree.root.to_string_lossy())
            .await
            .map_err(|e| internal(format!("couldn't read the worktree's threads: {e:#}")))?
            .into_iter()
            .filter(|other| {
                other.id != id
                    && other.archived_unix.is_none()
                    && other.parent_thread_id.is_none()
                    && !other.ephemeral
            })
            .collect();
        others.sort_by_key(|other| std::cmp::Reverse((other.updated_unix, other.sequence)));
        Ok(others)
    }

    /// Whether another thread goes on working in thread `id`'s
    /// `worktree` ([`Self::others_in_worktree`]).
    async fn worktree_shared(
        &self,
        id: &str,
        worktree: Option<&koda_git::worktree::ManagedWorktree>,
    ) -> Result<bool, ErrorObject> {
        match worktree {
            Some(worktree) => Ok(!self.others_in_worktree(id, worktree).await?.is_empty()),
            None => Ok(false),
        }
    }

    /// Close the side chats and reviews open in `worktree`, which is about
    /// to go with the thread archived: as a sub-agent's thread goes with
    /// its parent, a side question goes with the thread it was asked of,
    /// rather than run on in a folder that is gone. Closed before the last
    /// look for work, so what one changed counts.
    async fn close_side_chats_in(&self, worktree: &koda_git::worktree::ManagedWorktree) {
        use koda_state::thread_store::ThreadStore;
        let inside = match self
            .context
            .db
            .threads_in_folder(&worktree.root.to_string_lossy())
            .await
        {
            Ok(inside) => inside,
            Err(e) => {
                tracing::warn!("couldn't read the worktree's threads: {e:#}");
                return;
            }
        };
        for side in inside {
            if side.ephemeral && self.is_open(&side.id) {
                self.close_for_removal(&side.id).await;
            }
        }
    }

    /// Record the newest of `others` as the thread working in thread
    /// `id`'s `worktree`, which `id` no longer will (archived or deleted),
    /// so the worktree goes when the last thread working in it is
    /// archived, through that thread's own checks.
    async fn hand_over_worktree(
        &self,
        id: &str,
        worktree: &koda_git::worktree::ManagedWorktree,
        others: &[koda_state::thread_store::ThreadInfo],
    ) {
        let Some(next) = others.first() else {
            return;
        };
        let root = worktree.root.clone();
        let (from, to) = (id.to_string(), next.id.clone());
        let handed =
            tokio::task::spawn_blocking(move || koda_git::worktree::hand_over(&root, &from, &to))
                .await;
        match handed {
            Ok(Ok(())) => tracing::info!(
                "kept worktree {} for thread {}, which works in it",
                worktree.root.display(),
                next.id
            ),
            Ok(Err(e)) => tracing::warn!(
                "couldn't hand worktree {} over to thread {}: {e}",
                worktree.root.display(),
                next.id
            ),
            Err(e) => tracing::warn!(
                "couldn't hand worktree {} over to thread {}: {e}",
                worktree.root.display(),
                next.id
            ),
        }
    }

    /// The worktree Koda made for thread `id`, which works in `folder`
    /// (`koda --worktree`, or a thread started with `worktree`).
    async fn own_worktree(
        &self,
        id: &str,
        folder: Option<&str>,
    ) -> Option<koda_git::worktree::ManagedWorktree> {
        let root = self.koda_home()?.join(WORKTREES);
        let folder = PathBuf::from(folder?);
        let id = id.to_string();
        tokio::task::spawn_blocking(move || koda_git::worktree::of_thread(&root, &folder, &id))
            .await
            .ok()
            .flatten()
    }

    /// Remove thread `id`'s worktree as it is archived. The thread then
    /// works in the repository the worktree came from, where it opens again
    /// if brought back, as Claude Code's app brings back an archived
    /// worktree thread; so does every other thread recorded in it (a
    /// fork archived before it, a side chat), each in the same folder of
    /// the repository. Only `discard` forces it: otherwise Koda refuses a
    /// checkout that has changes after all, and it stays, named in the log.
    async fn remove_worktree(
        &self,
        id: &str,
        worktree: koda_git::worktree::ManagedWorktree,
        discard: bool,
    ) {
        use koda_state::thread_store::ThreadStore;
        let checkout = worktree.root.clone();
        let source = worktree.source_root.clone();
        let root = worktree.root.clone();
        let removed =
            tokio::task::spawn_blocking(move || koda_git::worktree::remove(&worktree, discard))
                .await;
        match removed {
            Ok(Ok(())) => {
                tracing::info!("removed thread {id}'s worktree {}", root.display());
                let inside = match self
                    .context
                    .db
                    .threads_in_folder(&checkout.to_string_lossy())
                    .await
                {
                    Ok(inside) => inside,
                    Err(e) => {
                        tracing::warn!("couldn't read the worktree's threads: {e:#}");
                        Vec::new()
                    }
                };
                for moved in inside {
                    let Some(folder) = moved.project_root else {
                        continue;
                    };
                    let within = Path::new(&folder)
                        .strip_prefix(&checkout)
                        .map(Path::to_path_buf)
                        .unwrap_or_default();
                    let home = koda_git::worktree::join_within(&source, &within);
                    if let Err(e) = self
                        .context
                        .db
                        .set_thread_project_root(&moved.id, &home.to_string_lossy())
                        .await
                    {
                        tracing::warn!(
                            "couldn't move thread {} to {}: {e:#}",
                            moved.id,
                            home.display()
                        );
                    }
                }
            }
            Ok(Err(e)) => tracing::warn!("couldn't remove worktree {}: {e}", root.display()),
            Err(e) => tracing::warn!("couldn't remove worktree {}: {e}", root.display()),
        }
    }

    /// `thread/unarchive`: bring thread `id` back, with the threads of
    /// the sub-agents it ran, as Codex's `thread/unarchive` does, and
    /// answer with it as `thread/read` gives it. It isn't opened. Returns
    /// the threads restored, for their `thread/unarchived`.
    async fn unarchive_thread(
        &self,
        id: String,
    ) -> Result<(ThreadUnarchiveResponse, Vec<String>), ErrorObject> {
        use koda_state::thread_store::ThreadStore;
        let not_archived = || invalid(format!("thread {id} is not archived"));
        if self.stored(&id).await?.archived_unix.is_none() {
            return Err(not_archived());
        }
        let restored = self
            .context
            .db
            .unarchive_thread(&id)
            .await
            .map_err(|e| internal(format!("couldn't unarchive the thread: {e:#}")))?;
        if restored.is_empty() {
            return Err(not_archived());
        }
        let thread = self.with_status(thread::describe(&self.stored(&id).await?));
        Ok((ThreadUnarchiveResponse { thread }, restored))
    }

    /// Delete thread `id`, closing it first if it is open, as Codex's
    /// `thread/delete` does, and say so with `thread/deleted`.
    async fn delete_thread(&self, id: String) -> Result<ThreadDeleteResponse, ErrorObject> {
        use koda_state::thread_store::ThreadStore;
        // Deleting a thread leaves its worktree, but one another thread
        // works in passes to that thread, so archiving the last of them
        // removes it ([`Self::archive_thread`]).
        let folder = match self.context.db.get_thread(&id).await {
            Ok(stored) => stored.and_then(|stored| stored.project_root),
            Err(_) => None,
        };
        let worktree = self.own_worktree(&id, folder.as_deref()).await;
        self.close_for_removal(&id).await;
        // Its sub-agents' threads go with it, and a client may have one open by
        // its id: closed first too, or it goes on with nothing behind it.
        let descendants = self
            .context
            .db
            .descendants(&id)
            .await
            .map_err(|e| internal(format!("couldn't read the thread's sub-agents: {e:#}")))?;
        for descendant in &descendants {
            self.close_for_removal(descendant).await;
        }
        // Not while another process writes it, as Codex's `thread/delete`
        // takes the thread's writer lock. An id that names no thread is
        // left to the lookup below.
        let _writer = match thread::take_writer(&self.context.db, &id).await {
            Err(e) if e.code == codes::INVALID_REQUEST => return Err(e),
            held => held.ok(),
        };
        let deleted = self
            .context
            .db
            .delete_thread(&id)
            .await
            .map_err(|e| internal(format!("couldn't delete the thread: {e:#}")))?;
        if !deleted {
            return Err(invalid(format!("no thread {id:?}")));
        }
        if let Some(worktree) = worktree {
            match self.others_in_worktree(&id, &worktree).await {
                Ok(others) => self.hand_over_worktree(&id, &worktree, &others).await,
                Err(e) => tracing::warn!("{}", e.message),
            }
        }
        // One may have been resumed while another was closing.
        for descendant in &descendants {
            self.close_for_removal(descendant).await;
        }
        for thread_id in std::iter::once(id).chain(descendants) {
            self.pause_jobs_of(&thread_id, "Its thread was deleted.")
                .await;
            let deleted =
                ServerNotification::ThreadDeleted(ThreadDeletedNotification { thread_id });
            let _ = self.context.events.send(Outgoing::Notification(deleted));
        }
        Ok(ThreadDeleteResponse {})
    }

    /// The API key of provider `id` was set or removed: the open threads on it
    /// use what is so now from their next turn. Each read the key when it opened.
    async fn take_new_key(&self, id: &str) {
        for thread in self.threads.lock().await.values() {
            let _ = thread.send(ThreadCommand::NewKey {
                provider: id.to_string(),
            });
        }
    }

    /// Drop the results of thread tasks that have ended.
    async fn reap(&self) {
        let mut tasks = self.tasks.lock().await;
        while tasks.try_join_next().is_some() {}
    }

    /// Thread `id`'s task failed: it is no longer open, and every client
    /// is told why.
    async fn forget_failed(&self, id: &str, message: &str) {
        self.threads.lock().await.remove(id);
        self.handles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
        let _ = self
            .context
            .events
            .send(Outgoing::Notification(ServerNotification::Error(
                koda_protocol::server::ErrorNotification {
                    thread_id: id.to_string(),
                    turn_id: None,
                    error: koda_protocol::turn::TurnError {
                        message: format!("Koda's thread stopped on an internal error: {message}"),
                        code: None,
                    },
                    will_retry: false,
                    retry: None,
                },
            )));
        self.closed(id);
    }

    /// `thread` with what it is doing now, and its line then: an open thread's own account;
    /// a sub-agent's thread active while its run goes on in the thread
    /// that started it, as a Codex sub-agent's thread is a loaded thread
    /// with its own status; otherwise not loaded.
    fn with_status(
        &self,
        mut thread: koda_protocol::thread::Thread,
    ) -> koda_protocol::thread::Thread {
        use koda_protocol::thread::ThreadStatus;
        let open = self
            .context
            .statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&thread.id)
            .cloned();
        let running = || {
            thread.parent_thread_id.as_deref().is_some_and(|parent| {
                self.agent(parent)
                    .is_ok_and(|agent| agent.tools.bg_registry.agents().thread_running(&thread.id))
            })
        };
        let status = match open {
            Some(doing) => {
                thread.summary = doing.line.unwrap_or(thread.summary);
                doing.status
            }
            None if running() => ThreadStatus::Active {
                active_flags: Vec::new(),
            },
            None => ThreadStatus::NotLoaded,
        };
        thread.status = Some(status);
        thread
    }

    /// Thread `id` is no longer open: say so, to every client, as Codex
    /// says a thread was unloaded.
    fn closed(&self, id: &str) {
        let was_open = self
            .context
            .statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id)
            .is_some();
        if was_open {
            let _ = self.context.events.send(Outgoing::Notification(
                ServerNotification::ThreadStatusChanged(
                    koda_protocol::thread::ThreadStatusChangedNotification {
                        thread_id: id.to_string(),
                        status: koda_protocol::thread::ThreadStatus::NotLoaded,
                    },
                ),
            ));
        }
    }

    /// Close thread `id`: its task stops its turn, if one runs, and ends.
    async fn unsubscribe(&self, id: &str) -> ThreadUnsubscribeStatus {
        let Some(thread) = self.threads.lock().await.remove(id) else {
            return ThreadUnsubscribeStatus::NotLoaded;
        };
        self.closed(id);
        self.handles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
        let _ = thread.send(ThreadCommand::Shutdown {
            done: None,
            carry_over: false,
        });
        ThreadUnsubscribeStatus::Unsubscribed
    }

    /// Where a thread `client` starts comes from: the client by the name
    /// it gave (the host's own client when the connection gave none), and
    /// what that makes the thread, as Codex tells its TUI's threads from
    /// `codex exec`'s and an app's.
    fn origin(
        &self,
        client: Option<&str>,
        ephemeral: bool,
    ) -> koda_state::thread_store::ThreadOrigin {
        use koda_state::thread_store::source;
        let originator = client
            .map(str::to_string)
            .or_else(|| self.client.get().map(|info| info.name.clone()));
        let source = originator.as_deref().map(|name| match name {
            "koda-tui" => source::CLI,
            "koda-exec" => source::EXEC,
            crate::jobs::SCHEDULER => source::SCHEDULED,
            _ => source::APP_SERVER,
        });
        koda_state::thread_store::ThreadOrigin {
            source: source.map(str::to_string),
            originator,
            parent_thread_id: None,
            project_id: None,
            ephemeral,
        }
    }

    fn initialize(&self, client_info: ClientInfo) -> Answer {
        if self.client.set(client_info).is_err() {
            return Err(invalid("Already initialized"));
        }
        to_json(InitializeResponse {
            server_info: ServerInfo {
                name: "koda".to_string(),
                // Every Koda crate shares one version.
                version: env!("CARGO_PKG_VERSION").to_string(),
            },
        })
    }

    /// The mode a new thread starts in: the config file's, with `--mode`
    /// over it, else the host's default.
    fn new_thread_mode(&self) -> koda_core::trust::TrustMode {
        let config = &self.context.config;
        crate::config_file::load(&self.context.config_file)
            .ok()
            .and_then(|loaded| crate::config_file::mode(&loaded))
            .unwrap_or(config.trust)
    }

    /// The context a thread opens with: the host's, in `cwd` when one is
    /// given, with `config`'s values over the run's, as Codex's
    /// `thread/start` takes a `cwd` and a `config` map.
    fn thread_context(
        &self,
        cwd: Option<&str>,
        config: Option<&std::collections::BTreeMap<String, serde_json::Value>>,
    ) -> Result<thread::ThreadContext, ErrorObject> {
        let mut context = self.context.clone();
        if let Some(cwd) = cwd {
            context.project_root = thread_folder(cwd)?;
        }
        if let Some(config) = config.filter(|config| !config.is_empty()) {
            let overrides = config
                .iter()
                .map(|(key, value)| koda_config::Override::from_json(key, value))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| invalid(format!("config: {e}")))?;
            context.config_file = context.config_file.with_client_overrides(overrides);
        }
        Ok(context)
    }

    /// The folder stored thread `id` was started in, to resume it there;
    /// `None` for a thread too old to record one, or one not stored (the
    /// open itself says so). A recorded folder that no longer exists is
    /// refused rather than swapped for the server's.
    async fn stored_folder(&self, id: &str) -> Result<Option<String>, ErrorObject> {
        use koda_state::thread_store::ThreadStore;
        let stored =
            self.context.db.get_thread(id).await.map_err(|e| {
                ErrorObject::new(codes::INTERNAL_ERROR, format!("thread {id}: {e:#}"))
            })?;
        recorded_folder(id, stored.and_then(|stored| stored.project_root))
    }

    /// Open a thread: a new one, or the stored thread `resume` names
    /// (`thread/resume`, and a fork's copy).
    async fn start_thread(
        &self,
        resume: Option<String>,
        params: ThreadStartParams,
        mut origin: koda_state::thread_store::ThreadOrigin,
    ) -> Result<ThreadStartResponse, ErrorObject> {
        if let Some(id) = &resume
            && self.threads.lock().await.contains_key(id)
        {
            return Err(invalid(format!("thread {id}{ALREADY_OPEN}")));
        }
        if resume.is_none()
            && let Some(project) = params.project_id
        {
            crate::projects::read(&self.context.db, &project).await?;
            origin.project_id = Some(project);
        }
        let policy = params.approval_policy.unwrap_or_default();
        let choice = crate::settings::ModelChoice {
            provider: params.model_provider,
            base_url: params.base_url,
            model: params.model,
            mode_named: params
                .config
                .as_ref()
                .is_some_and(|config| config.contains_key("mode")),
        };
        let resuming = resume.is_some();
        // A new thread in a worktree of its own: made first, in Koda's
        // worktrees folder, as `koda --worktree` makes it.
        let worktree = match (resuming, params.worktree) {
            (false, Some(true)) => {
                let source = params
                    .cwd
                    .as_deref()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.context.project_root.clone());
                let root = self
                    .koda_home()
                    .ok_or_else(|| internal("no config folder for worktrees"))?
                    .join(WORKTREES);
                let made =
                    tokio::task::spawn_blocking(move || koda_git::worktree::create(&root, &source))
                        .await
                        .map_err(|e| internal(format!("couldn't make a worktree: {e}")))?
                        .map_err(|e| invalid(format!("couldn't make a worktree: {e}")))?;
                Some(made)
            }
            _ => None,
        };
        let cwd = match &worktree {
            Some(made) => Some(made.cwd.to_string_lossy().into_owned()),
            None => params.cwd.clone(),
        };
        let opened = match self.thread_context(cwd.as_deref(), params.config.as_ref()) {
            Ok(context) => thread::open(context, resume, policy, choice, origin).await,
            Err(e) => Err(e),
        };
        let mut opened = match opened {
            Ok(opened) => opened,
            Err(e) => {
                // Nothing of anyone's is in it yet.
                if let Some(made) = worktree {
                    let _ = tokio::task::spawn_blocking(move || {
                        koda_git::worktree::remove(&made, true)
                    })
                    .await;
                }
                return Err(e);
            }
        };
        let id = opened.thread.id.clone();
        // The worktree is the thread's, for its archive to remove.
        if let Some(made) = &worktree
            && let Err(e) = koda_git::worktree::bind_thread(&made.root, &id)
        {
            tracing::warn!(
                "couldn't record thread {id} for {}: {e}",
                made.root.display()
            );
        }
        // Before anything runs in it.
        opened.handles.agent.tools.set_folder_access(Some(Arc::new(
            folder_access::HostFolders::new(self.me.clone(), id.clone()),
        )));
        self.connect_tools(&opened, &id);
        // A resumed thread comes back with its turns, as Codex's
        // `thread/resume` does.
        if resuming {
            opened.thread.turns = crate::history::turns_for_resume(&self.context.db, &id)
                .await
                .map_err(history_error)?;
            // A turn cut off with the server that ran it left no line, and a
            // thread from before lines were kept has none yet.
            let told = opened.thread.summary.take();
            opened.thread.summary = opened.task.sink().recall(&opened.thread.turns, Some(told));
            // Its stored token counts, on the turn they were last counted
            // on, as Codex replays a thread's when a client attaches.
            if let (Some(token_usage), Some(last)) =
                (opened.restored_usage.take(), opened.thread.turns.last())
            {
                let _ = self.context.events.send(Outgoing::Notification(
                    ServerNotification::ThreadTokenUsageUpdated(
                        koda_protocol::thread::ThreadTokenUsageUpdatedNotification {
                            thread_id: id.clone(),
                            turn_id: last.id.clone(),
                            token_usage,
                        },
                    ),
                ));
            }
        }
        let mut threads = self.threads.lock().await;
        // It may have been opened meanwhile.
        if threads.contains_key(&id) {
            return Err(invalid(format!("thread {id}{ALREADY_OPEN}")));
        }
        self.handles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.clone(), opened.handles);
        // A panic in the thread (a tool, a provider) ends this thread
        // alone: its turn fails, its clients are told, and the host forgets
        // it, as Codex's unwinding build keeps the server up.
        let sink = opened.task.sink();
        let ended = self.ended.clone();
        let thread_id = id.clone();
        let commands = opened.commands;
        let cut_off_by = Arc::clone(&sink);
        let task = self.tasks.lock().await.spawn(async move {
            use futures_util::FutureExt;
            let ran = std::panic::AssertUnwindSafe(opened.task.run())
                .catch_unwind()
                .await;
            let failed = ran.err().map(|panic| panic_message(panic.as_ref()));
            if let Some(message) = &failed {
                tracing::error!("koda serve: thread {thread_id} failed: {message}");
                sink.crashed(message);
            }
            let _ = ended.send((thread_id, failed));
        });
        threads.insert(
            id.clone(),
            OpenThread {
                commands,
                sink: cut_off_by,
                task,
            },
        );
        Ok(ThreadStartResponse {
            thread: opened.thread,
        })
    }

    /// Hand the client's answer to the thread whose request it is.
    async fn route(&self, id: RequestId, result: Answer) {
        let owner = self
            .context
            .open_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id)
            .cloned();
        let Some(thread_id) = owner else {
            tracing::debug!("an answer to request {id}, which isn't open");
            return;
        };
        // Whatever a scheduled job's run asked, someone is here now. An error is
        // Koda's own no, to what nobody answered.
        if result.is_ok()
            && let Some(handles) = self
                .handles
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&thread_id)
        {
            let reviews = handles.agent.tools.reviews();
            reviews.answered(&self.context.db, &thread_id);
        }
        if let Some(thread) = self.threads.lock().await.get(&thread_id) {
            let _ = thread.send(ThreadCommand::Respond { id, result });
        }
    }

    /// Tell every thread to stop, wait a while for their turns to wind
    /// down, then stop what's left.
    async fn stop_threads(&self) {
        self.memories.stop();
        self.handles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        let open: Vec<OpenThread> = self.threads.lock().await.drain().map(|(_, s)| s).collect();
        // The process is going, not the threads: what runs in their
        // background is recorded for their next process, as Codex's daemon
        // snapshots the turns its shutdown interrupts.
        for thread in &open {
            let _ = thread.send(ThreadCommand::Shutdown {
                done: None,
                carry_over: true,
            });
        }
        let mut tasks = self.tasks.lock().await;
        let _ = tokio::time::timeout(THREAD_STOP, async {
            while tasks.join_next().await.is_some() {}
        })
        .await;
        // One still running is cut off: its turn's end is said before its
        // task is stopped, so the client sees every turn it saw start end.
        for thread in open.iter().filter(|thread| !thread.task.is_finished()) {
            tracing::warn!("a thread didn't stop in time; cutting its turn off");
            thread.cut_off().await;
        }
        tasks.shutdown().await;
    }

    async fn state(&self) -> Result<StateReadResponse, ErrorObject> {
        let config = &self.context.config;
        // The model a new thread would start on: the one config.toml saves,
        // read now, as a thread start reads it (`with_saved`), so a model
        // a client saved as the default since Koda started shows.
        let host_provider = config.provider_type.to_string();
        let loaded = crate::config_file::load(&self.context.config_file).ok();
        let saved = loaded.as_ref().map(crate::config_file::values);
        // Its effort too, by the rule a thread start follows.
        let mut started = config.clone();
        if let Some(loaded) = &loaded {
            crate::config_file::apply_settings(&mut started, loaded);
        }
        let (model_provider, model) = match saved.as_ref().and_then(|s| s.model_provider.clone()) {
            Some(provider) if provider == host_provider => (
                provider,
                saved
                    .as_ref()
                    .and_then(|s| s.model.clone())
                    .unwrap_or_else(|| config.model.clone()),
            ),
            Some(provider) => match saved.as_ref().and_then(|s| s.model.clone()) {
                Some(model) => (provider, model),
                None => (host_provider, config.model.clone()),
            },
            None => (host_provider, config.model.clone()),
        };
        let model = loaded
            .as_ref()
            .and_then(|loaded| crate::config_file::agents_model(loaded, config, &model_provider))
            .unwrap_or(model);
        // As the model takes it: none for one that takes none.
        let effort = started.model_settings.reasoning_effort.and_then(|chosen| {
            koda_core::model_effort::sent(&model_provider, &model, Some(&chosen))
        });
        Ok(StateReadResponse {
            model,
            model_provider,
            effort,
            base_url: config.base_url.clone(),
            context_window: config.max_context_tokens as u64,
            mode: self.new_thread_mode(),
            sandbox: self.context.sandbox.clone(),
        })
    }
}

/// Thread `id`'s recorded `folder`, if it still exists: `None` when none
/// was recorded, and a refusal when it is gone, rather than the server's
/// folder in its place.
fn recorded_folder(id: &str, folder: Option<String>) -> Result<Option<String>, ErrorObject> {
    let Some(folder) = folder else {
        return Ok(None);
    };
    if !Path::new(&folder).is_dir() {
        return Err(invalid(format!(
            "thread {id}'s folder {folder} no longer exists; give a cwd to open it elsewhere"
        )));
    }
    Ok(Some(folder))
}

/// A thread's folder as a client names it: absolute, an existing folder,
/// without symlinks, as the host's own is.
fn thread_folder(cwd: &str) -> Result<PathBuf, ErrorObject> {
    folder_named("cwd", cwd)
}

/// The folder `path` names, for a refusal that calls it `what`.
pub(crate) fn folder_named(what: &str, path: &str) -> Result<PathBuf, ErrorObject> {
    let named = std::path::Path::new(path);
    if !named.is_absolute() {
        return Err(invalid(format!("{what} {path:?} must be an absolute path")));
    }
    let folder = named
        .canonicalize()
        .map_err(|e| invalid(format!("{what} {path:?}: {e}")))?;
    if !folder.is_dir() {
        return Err(invalid(format!("{what} {path:?} isn't a folder")));
    }
    Ok(folder)
}

/// Refuse to archive thread `id` while its worktree holds work its removal
/// would lose: uncommitted changes, and commits on no branch. The worktree
/// is detached, so a commit made there is kept only by a branch someone
/// makes; Claude Code counts a worktree's new commits as work before it
/// removes one, as it counts changed files. The refusal says how to keep
/// the work, and its data (`worktreeChanges`) is what the app reads to ask
/// "Archive anyway". A worktree git can't read is kept, as one with work is.
/// A submodule alone refuses nothing: committing can't keep its work, and the
/// removal that follows leaves a worktree with one in place, as git's own
/// removal does; with other work, the refusal names it, since archiving
/// anyway deletes its repository too.
async fn refuse_unkept_work(
    id: &str,
    worktree: &koda_git::worktree::ManagedWorktree,
) -> Result<(), ErrorObject> {
    let root = worktree.root.clone();
    let (changes, commits, submodules) = tokio::task::spawn_blocking(move || {
        (
            koda_git::worktree::changed_files(&root),
            koda_git::worktree::commits_on_no_branch(&root),
            koda_git::has_checked_out_submodules(&root),
        )
    })
    .await
    .map_err(|e| internal(format!("couldn't look at the worktree: {e}")))?;
    let what = match (&changes, &commits) {
        (Ok(false), Ok(0)) => return Ok(()),
        (Err(e), _) | (_, Err(e)) => format!("work git couldn't check ({e})"),
        (Ok(changed), Ok(n)) => {
            let mut parts = Vec::new();
            if *changed {
                parts.push("uncommitted changes".to_string());
            }
            match *n {
                0 => {}
                1 => parts.push("a commit on no branch".to_string()),
                n => parts.push(format!("{n} commits on no branch")),
            }
            parts.join(" and ")
        }
    };
    let (changes, commits) = (changes.unwrap_or(true), commits.ok());
    // Its changes, or a repository `git submodule deinit` left, aren't looked
    // at, and its repository goes with the worktree when archived anyway.
    let submodule = if submodules {
        ". Archiving anyway also deletes its submodule's repository, with any \
         commits not pushed from it"
    } else {
        ""
    };
    let mut refused = invalid(format!(
        "thread {id}'s worktree at {} has {what}: to keep them, put them on a branch \
         (`git switch -c <name>` in the worktree, then commit), or archive it anyway to \
         discard them{submodule}",
        worktree.root.display()
    ));
    refused.data = Some(serde_json::json!({
        "worktreeChanges": true,
        "worktree": worktree.root.display().to_string(),
        "uncommittedChanges": changes,
        "commitsOnNoBranch": commits,
        "submodule": submodules,
    }));
    Err(refused)
}

/// `gitDiffToRemote`: what `cwd`'s working tree changes against the closest
/// commit a remote has (`koda_git::diff_to_remote`), read on a blocking
/// thread. Codex's fails outside a repository as this does.
async fn git_diff_to_remote(
    params: koda_protocol::git::GitDiffToRemoteParams,
) -> Result<koda_protocol::git::GitDiffToRemoteResponse, ErrorObject> {
    let folder = thread_folder(&params.cwd)?;
    let found = tokio::task::spawn_blocking(move || koda_git::diff_to_remote(&folder))
        .await
        .map_err(|e| invalid(format!("the diff stopped: {e}")))?;
    let found = found.ok_or_else(|| {
        invalid(format!(
            "{} isn't in a git repository with a commit, or git couldn't read it",
            params.cwd
        ))
    })?;
    Ok(koda_protocol::git::GitDiffToRemoteResponse {
        sha: found.sha,
        diff: found.diff,
        base_ref: found.base_ref,
        untracked_left_out: (found.untracked_left_out > 0)
            .then(|| u32::try_from(found.untracked_left_out).unwrap_or(u32::MAX)),
    })
}

/// The folder `thread/list` filters on, as Codex resolves `thread/list`'s
/// `cwd`: `~` for the home folder, a relative path against the host's folder,
/// then `.` and `..` removed by the path's text, without touching the disk.
/// So `/a/../a/b` lists the threads of `/a/b`, and a folder that no longer
/// exists still lists its threads.
fn listed_folder(cwd: &str, host_folder: &Path, home: Option<&Path>) -> PathBuf {
    use std::path::Component;
    let written = match (cwd.strip_prefix('~'), home) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
            home.join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(cwd),
    };
    let mut folder = PathBuf::new();
    for part in host_folder.join(written).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                folder.pop();
            }
            other => folder.push(other),
        }
    }
    folder
}

/// A fork's name: "Fork of" what the source is called, within a name's
/// length, or "Fork" for a source with neither name nor prompt.
fn fork_name(source: Option<&str>) -> String {
    let Some(source) = source.map(str::trim).filter(|s| !s.is_empty()) else {
        return "Fork".to_string();
    };
    let name = format!("Fork of {source}");
    if name.chars().count() <= MAX_THREAD_NAME {
        return name;
    }
    let mut name: String = name.chars().take(MAX_THREAD_NAME - 1).collect();
    name.push('\u{2026}');
    name
}

fn history_error(e: String) -> ErrorObject {
    internal(format!("couldn't read the thread's history: {e}"))
}

pub(crate) fn to_json<T: serde::Serialize>(response: T) -> Answer {
    serde_json::to_value(response)
        .map_err(|e| ErrorObject::new(codes::INTERNAL_ERROR, format!("response encoding: {e}")))
}

#[cfg(test)]
mod fork_name_tests {
    use super::*;

    #[test]
    fn a_fork_is_named_after_its_source_within_a_name_s_length() {
        assert_eq!(fork_name(Some(" Parser work ")), "Fork of Parser work");
        assert_eq!(fork_name(Some("")), "Fork");
        assert_eq!(fork_name(None), "Fork");
        let long = fork_name(Some(&"x".repeat(200)));
        assert_eq!(long.chars().count(), MAX_THREAD_NAME);
        assert!(long.ends_with('\u{2026}'));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use koda_core::config::ProviderType;

    #[test]
    fn a_listed_folder_is_resolved_by_its_text() {
        let host = Path::new("/work/app");
        let home = Path::new("/home/me");
        let folder = |cwd: &str| listed_folder(cwd, host, Some(home));
        assert_eq!(folder("/work/app"), PathBuf::from("/work/app"));
        assert_eq!(folder("/work/app/"), PathBuf::from("/work/app"));
        assert_eq!(folder("/work/../work/app"), PathBuf::from("/work/app"));
        assert_eq!(folder("/work/./app/."), PathBuf::from("/work/app"));
        assert_eq!(folder("."), PathBuf::from("/work/app"));
        assert_eq!(folder("../lib"), PathBuf::from("/work/lib"));
        assert_eq!(folder("/../../x"), PathBuf::from("/x"));
        assert_eq!(folder("~"), PathBuf::from("/home/me"));
        assert_eq!(folder("~/src/../repo"), PathBuf::from("/home/me/repo"));
        // `~name` isn't this user's home; it stays a folder name.
        assert_eq!(folder("~other"), PathBuf::from("/work/app/~other"));
        assert_eq!(
            listed_folder("~/repo", host, None),
            PathBuf::from("/work/app/~/repo")
        );
    }

    /// A host on a scratch database. Keep the directory while it runs.
    async fn host() -> (mpsc::Sender<HostCommand>, JoinHandle<()>, tempfile::TempDir) {
        let (tx, handle, dir, _) = host_with_events().await;
        (tx, handle, dir)
    }

    /// [`host`], with what it sends its client.
    async fn host_with_events() -> (
        mpsc::Sender<HostCommand>,
        JoinHandle<()>,
        tempfile::TempDir,
        mpsc::UnboundedReceiver<Outgoing>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::init(dir.path()).await.unwrap();
        let (events, received) = mpsc::unbounded_channel();
        let (tx, handle) = spawn(HostArgs {
            config: KodaConfig::default_for_testing(ProviderType::LMStudio),
            config_file: koda_config::ConfigFile::in_dir(dir.path()),
            config_warnings: Vec::new(),
            project_root: dir.path().to_path_buf(),
            db,
            jobs: None,
            sandbox: SandboxState {
                backend: "seatbelt".to_string(),
                available: true,
                reason: None,
                setup_hint: None,
            },
            events,
        });
        (tx, handle, dir, received)
    }
    use serde_json::json;

    /// A thread whose task panics ends alone: every client is told, the
    /// host forgets it, and it opens again from the store. The host and
    /// its other threads go on, as in Codex's unwinding build.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_thread_that_panics_ends_alone_and_opens_again() {
        let (tx, host, _dir, mut events) = host_with_events().await;
        ask(&tx, "initialize", initialize()).await.unwrap();
        let start = |_: ()| ask(&tx, "thread/start", json!({}));
        let failing = start(()).await.unwrap()["thread"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let other = start(()).await.unwrap()["thread"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        tx.send(HostCommand::PanicThread {
            thread_id: failing.clone(),
        })
        .await
        .unwrap();
        // Told why, then that it isn't open.
        let mut told = false;
        loop {
            // Long enough for a busy machine.
            let message = tokio::time::timeout(std::time::Duration::from_secs(30), events.recv())
                .await
                .expect("the failure is said")
                .unwrap();
            match message {
                Outgoing::Notification(ServerNotification::Error(error)) => {
                    assert_eq!(error.thread_id, failing);
                    assert!(error.error.message.contains("a test's panic"), "{error:?}");
                    told = true;
                }
                Outgoing::Notification(ServerNotification::ThreadStatusChanged(changed))
                    if changed.thread_id == failing =>
                {
                    assert_eq!(
                        changed.status,
                        koda_protocol::thread::ThreadStatus::NotLoaded
                    );
                    break;
                }
                _ => {}
            }
        }
        assert!(told, "the error comes first");

        // The host goes on: the other thread still answers, and the failed
        // one opens again from the store.
        let read = ask(&tx, "thread/read", json!({"threadId": other}))
            .await
            .unwrap();
        assert_eq!(read["thread"]["status"]["type"], "idle", "{read}");
        let reopened = ask(&tx, "thread/resume", json!({"threadId": failing}))
            .await
            .unwrap();
        assert_eq!(reopened["thread"]["id"], failing.as_str());
        assert!(!host.is_finished());
    }

    /// A thread opens again in its own mode, and in the one the request's
    /// `config` names over it, as Codex's `thread/resume` takes overrides; so
    /// does a fork's copy, which leaves the source's alone.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_mode_named_on_resume_or_fork_wins_over_the_stored_one() {
        let (tx, _host, _dir, _events) = host_with_events().await;
        ask(&tx, "initialize", initialize()).await.unwrap();
        let started = ask(&tx, "thread/start", json!({})).await.unwrap();
        let id = started["thread"]["id"].as_str().unwrap().to_string();
        assert_eq!(started["thread"]["mode"], "auto");
        let plan = json!({"mode": "plan"});

        let params = json!({"threadId": id, "config": plan});
        let forked = ask(&tx, "thread/fork", params.clone()).await.unwrap();
        assert_eq!(forked["thread"]["mode"], "plan");
        for (params, mode) in [
            (json!({"threadId": id}), "auto"),
            (params, "plan"),
            (json!({"threadId": id}), "plan"),
        ] {
            let closed = json!({"threadId": id});
            ask(&tx, "thread/unsubscribe", closed).await.unwrap();
            let resumed = ask(&tx, "thread/resume", params).await.unwrap();
            assert_eq!(resumed["thread"]["mode"], mode);
        }
    }

    /// The store gives a search its candidates a page at a time, and a
    /// candidate only seems to match when the term is in text that isn't
    /// searched. A search reads on through such pages to the threads that
    /// do match, and its cursor goes on from the last one it gave.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_reads_past_a_page_of_threads_that_only_seemed_to_match() {
        use koda_state::thread_store::{ITEM_KIND, ThreadStore, TurnRecord};
        let (tx, _host, dir) = host().await;
        ask(&tx, "initialize", initialize()).await.unwrap();
        let db = Database::init(dir.path()).await.unwrap();
        let thread_with = |item: Value| {
            let db = db.clone();
            let root = dir.path().to_path_buf();
            async move {
                let thread = db.create_thread("default", &root).await.unwrap();
                let record = TurnRecord {
                    turn_id: "t1".into(),
                    kind: ITEM_KIND.into(),
                    payload: item.to_string(),
                };
                db.append_turn_records(&thread, &[record]).await.unwrap();
                thread
            }
        };
        let says = json!({"type": "agentMessage", "id": "m1", "text": "An okapi, at last."});
        // The model's reasoning is stored and not searched.
        let thinks = json!({"type": "reasoning", "id": "r1", "text": "Is it an okapi?"});
        let oldest = thread_with(says.clone()).await;
        for _ in 0..SEARCH_SCAN_PAGE + 3 {
            thread_with(thinks.clone()).await;
        }
        let newest = thread_with(says).await;

        let ids = |found: &Value| -> Vec<String> {
            found["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|result| result["thread"]["id"].as_str().unwrap().to_string())
                .collect()
        };
        let all = ask(&tx, "thread/search", json!({"searchTerm": "okapi"}))
            .await
            .unwrap();
        assert_eq!(ids(&all), [newest.clone(), oldest.clone()], "{all}");
        assert!(all["nextCursor"].is_null(), "{all}");

        let first = ask(
            &tx,
            "thread/search",
            json!({"searchTerm": "okapi", "limit": 1}),
        )
        .await
        .unwrap();
        assert_eq!(ids(&first), [newest], "{first}");
        let second = ask(
            &tx,
            "thread/search",
            json!({"searchTerm": "okapi", "limit": 1, "cursor": first["nextCursor"]}),
        )
        .await
        .unwrap();
        assert_eq!(ids(&second), [oldest], "{second}");
        assert!(second["nextCursor"].is_null(), "{second}");
    }

    /// A client reads the scheduled jobs, changes one and removes it, and
    /// every client hears of a change, but not of one that didn't happen.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_client_reads_changes_and_removes_a_job() {
        let (tx, host, dir, mut events) = host_with_events().await;
        ask(&tx, "initialize", initialize()).await.unwrap();
        let db = Database::init(dir.path()).await.unwrap();
        let id = db.create_job(weekday_job(), 1_000).await.unwrap().id;

        let listed = ask(&tx, "job/list", json!({})).await.unwrap();
        assert_eq!(listed["data"][0]["scheduleText"], "Weekdays at 9:00 AM");
        let read = ask(&tx, "job/read", json!({ "jobId": id })).await.unwrap();
        assert_eq!(read["job"], listed["data"][0]);

        let refused = ask(&tx, "job/update", json!({ "jobId": id, "name": "" })).await;
        assert!(refused.unwrap_err().message.contains("can't be empty"));
        let with = json!({
            "cwd": "no/such", "modelProvider": "openai", "model": "m",
        });
        let refused = ask(&tx, "job/update", json!({ "jobId": id, "runsWith": with })).await;
        assert!(refused.unwrap_err().message.contains("absolute"));
        let paused = json!({ "jobId": id, "status": "paused" });
        let paused = ask(&tx, "job/update", paused).await.unwrap();
        assert_eq!(paused["job"]["status"], "paused");
        assert_eq!(paused["job"]["nextRunAt"], Value::Null);
        for deleted in [true, false] {
            let answer = ask(&tx, "job/delete", json!({ "jobId": id }))
                .await
                .unwrap();
            assert_eq!(answer["deleted"], deleted);
        }
        let gone = ask(&tx, "job/read", json!({ "jobId": id })).await;
        assert!(gone.unwrap_err().message.contains("no job"));

        drop(tx);
        host.await.unwrap();
        let told = told_of_jobs(&mut events).await;
        assert_eq!(told.len(), 2, "{told:?}");
        assert_eq!(told[0]["params"]["job"], paused["job"]);
        assert_eq!(
            told[1],
            json!({ "method": "job/deleted", "params": { "jobId": id } })
        );
    }

    /// What clients were told of jobs until the host stopped.
    async fn told_of_jobs(events: &mut mpsc::UnboundedReceiver<Outgoing>) -> Vec<Value> {
        let mut told = Vec::new();
        while let Some(message) = events.recv().await {
            if let Outgoing::Notification(notice) = message
                && notice.method().starts_with("job/")
            {
                told.push(serde_json::to_value(&notice).unwrap());
            }
        }
        told
    }

    fn weekday_job() -> koda_state::db::jobs::NewJob {
        koda_state::db::jobs::NewJob {
            name: "Check the build".into(),
            prompt: "Look at the last build.".into(),
            description: None,
            until: None,
            request: Some("check the build on workdays".into()),
            schedule: koda_state::db::jobs::JobSchedule::Cron("0 9 * * 1-5".into()),
            next_run_at: Some(4_000_000_000),
            thread_id: None,
            created_by: None,
            folder: "/work".into(),
            provider: "anthropic".into(),
            base_url: None,
            model: "claude-opus".into(),
            effort: None,
        }
    }

    async fn ask(tx: &mpsc::Sender<HostCommand>, method: &str, params: Value) -> Answer {
        let (reply, answer) = oneshot::channel();
        let request = rpc::Request::new(RequestId::Integer(1), method, Some(params));
        tx.send(HostCommand::Request {
            request,
            reply,
            client: None,
        })
        .await
        .unwrap();
        answer.await.unwrap()
    }

    fn initialize() -> Value {
        json!({"clientInfo": {"name": "test", "version": "1"}})
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_stops_the_host() {
        let (tx, host, _dir) = host().await;
        let (done, stopped) = oneshot::channel();
        tx.send(HostCommand::Shutdown { done }).await.unwrap();
        stopped.await.unwrap();
        host.await.unwrap();
        assert!(tx.is_closed());
    }
}
