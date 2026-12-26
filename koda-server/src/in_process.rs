//! Koda's host in the caller's process: [`launch`] starts it, a
//! [`RequestHandle`] sends it requests, and its notifications and server
//! requests arrive on [`Launched::events`]. `koda_client::InProcessClient`
//! wraps it for a front end, as Codex's `app-server-client` wraps
//! `codex_app_server::in_process`; [`crate::stdio::serve`] puts it on a
//! pipe.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use koda_config::ConfigFile;
use koda_core::config::KodaConfig;
use koda_protocol::Method;
use koda_protocol::rpc::{ErrorObject, RequestId};
use koda_state::db::Database;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::events::Outgoing;
use crate::host::{self, HostArgs, HostCommand};
use crate::{config_file, settings};

/// How long [`stop_host`] waits before stopping the host by force.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Sends requests to the host. Cheap to clone, so a task can send one
/// while another reads events.
#[derive(Clone)]
pub struct RequestHandle {
    pub(crate) commands: mpsc::Sender<HostCommand>,
    pub(crate) next_id: Arc<AtomicI64>,
}

impl RequestHandle {
    /// Call method `M` and wait for its response.
    pub async fn request<M: Method>(&self, params: M::Params) -> Result<M::Response, RequestError> {
        self.request_as::<M>(params, None).await
    }

    /// [`Self::request`], said to come from `client`, whose name a thread it
    /// starts records.
    pub(crate) async fn request_as<M: Method>(
        &self,
        params: M::Params,
        client: Option<&str>,
    ) -> Result<M::Response, RequestError> {
        let id = RequestId::Integer(self.next_id.fetch_add(1, Ordering::Relaxed));
        let request =
            koda_protocol::encode::<M>(id, &params).map_err(|source| RequestError::Encode {
                method: M::NAME,
                source,
            })?;
        let (reply, answer) = oneshot::channel();
        let closed = || RequestError::Closed { method: M::NAME };
        self.commands
            .send(HostCommand::Request {
                request,
                reply,
                client: client.map(Arc::from),
            })
            .await
            .map_err(|_| closed())?;
        let result = answer
            .await
            .map_err(|_| closed())?
            .map_err(|error| RequestError::Server {
                method: M::NAME,
                error,
            })?;
        if let Some(command) = crate::host::after_answer(M::NAME, &result) {
            let _ = self.commands.send(command).await;
        }
        serde_json::from_value(result).map_err(|source| RequestError::Decode {
            method: M::NAME,
            source,
        })
    }

    /// Answer the server request `id`: its response as JSON, or an error,
    /// which Koda reads as no.
    pub async fn respond(
        &self,
        id: RequestId,
        result: Result<serde_json::Value, ErrorObject>,
    ) -> Result<(), RequestError> {
        self.commands
            .send(HostCommand::Response { id, result })
            .await
            .map_err(|_| RequestError::Closed { method: "response" })
    }

    /// What stops this host from outside the runtime. Called on it.
    pub fn stopper(&self) -> HostStopper {
        HostStopper {
            commands: self.commands.downgrade(),
            runtime: tokio::runtime::Handle::current(),
        }
    }

    /// Stop the host `host` this handle sends to, stopping running turns
    /// and cancelling requests still running. Waits up to five seconds,
    /// then stops it by force.
    pub async fn shutdown(&self, host: JoinHandle<()>) {
        stop_host(&self.commands, host).await;
    }
}

/// Stops a host from a thread that isn't the runtime's, such as a signal
/// handler's. It doesn't keep the host open: a host whose clients are gone
/// still ends.
pub struct HostStopper {
    commands: mpsc::WeakSender<HostCommand>,
    runtime: tokio::runtime::Handle,
}

impl HostStopper {
    /// Stop the host as [`RequestHandle::shutdown`] does, and wait until its
    /// threads, and the commands they run, have stopped: at most five
    /// seconds.
    pub fn stop(self) {
        let (done, stopped) = std::sync::mpsc::channel::<()>();
        // On the runtime, whose workers run the host. If the runtime is
        // going down already, the task is dropped, `done` with it, and the
        // wait ends.
        self.runtime.spawn(async move {
            let _done = done;
            let Some(commands) = self.commands.upgrade() else {
                return;
            };
            let (done, stopped) = oneshot::channel();
            if commands.send(HostCommand::Shutdown { done }).await.is_ok() {
                let _ = stopped.await;
            }
        });
        // Disconnected is the end.
        let _ = stopped.recv_timeout(SHUTDOWN_TIMEOUT);
    }
}

/// Where a host keeps its state and works.
pub struct HostStart {
    pub config_file: ConfigFile,
    pub project_root: PathBuf,
    pub home: PathBuf,
    /// The way to the scheduler of a shared server, the one kind of host whose
    /// jobs run.
    pub jobs: Option<Arc<crate::scheduler::Jobs>>,
}

/// A running host, not yet initialized: the way in, its task, and its
/// queue of notifications and server requests.
pub struct Launched {
    pub requests: RequestHandle,
    pub host: JoinHandle<()>,
    pub events: mpsc::UnboundedReceiver<Outgoing>,
    /// The host's store, for the shared server's scheduler; `None` for a
    /// connection to another process's host.
    pub(crate) db: Option<Database>,
}

/// Open the database, read the config and start a host. Its client sends
/// `initialize`: the in-process client itself, a `koda serve` client over
/// the wire.
pub async fn launch(
    args: HostStart,
    config: Option<KodaConfig>,
    sandbox: Option<koda_protocol::state::SandboxState>,
) -> Result<Launched, RequestError> {
    let db = Database::init(&args.home)
        .await
        .map_err(|e| RequestError::Database(format!("{e:#}")))?;
    let loaded = config_file::load_config(&args.config_file).map_err(RequestError::Config)?;
    let mut config = match config {
        Some(config) => config,
        None => config_file::host_config(&args.project_root, &args.home, &loaded)
            .map_err(RequestError::Agent)?,
    };
    // Everything the host keeps in Koda's folder comes from its own, the
    // one its config file and database are in, not the environment's: the
    // instruction file, notes, skills, agents and worktrees, as Codex reads
    // them from its config's `codex_home`. A host given a scratch folder
    // (a test's, an eval run's) then never reads the user's real one.
    config.koda_home = Some(args.home.clone());
    let sandbox = match sandbox {
        Some(sandbox) => sandbox,
        // The check may start a process, so it runs off the async
        // threads.
        None => tokio::task::spawn_blocking(settings::probe_sandbox)
            .await
            .unwrap_or_else(|e| koda_protocol::state::SandboxState {
                backend: "none".to_string(),
                available: false,
                reason: Some(format!("the sandbox check failed: {e}")),
                setup_hint: None,
            }),
    };
    let config_warnings = config_file::warnings(&args.config_file, &loaded);
    let config_file = config_file::with_agents_address(args.config_file, &loaded, &config);
    // Stored API keys reach the threads through the environment; one
    // already set there wins.
    if let Err(e) = koda_core::keystore::inject_into_env(&db).await {
        tracing::warn!("couldn't load the stored API keys: {e:#}");
    }
    let (events_tx, events) = mpsc::unbounded_channel();
    let store = db.clone();
    if let Some(jobs) = &args.jobs {
        jobs.tell_through(&events_tx);
    }
    let (commands, host) = host::spawn(HostArgs {
        config,
        config_file,
        config_warnings,
        project_root: args.project_root,
        db,
        jobs: args.jobs,
        sandbox,
        events: events_tx,
    });
    Ok(Launched {
        requests: RequestHandle {
            commands,
            next_id: Arc::new(AtomicI64::new(1)),
        },
        host,
        events,
        db: Some(store),
    })
}

/// Stop a host, stopping running turns and cancelling requests still
/// running. Waits up to five seconds, then stops it by force.
pub(crate) async fn stop_host(commands: &mpsc::Sender<HostCommand>, mut host: JoinHandle<()>) {
    let (done, stopped) = oneshot::channel();
    if commands.send(HostCommand::Shutdown { done }).await.is_ok() {
        let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, stopped).await;
    }
    if tokio::time::timeout(SHUTDOWN_TIMEOUT, &mut host)
        .await
        .is_err()
    {
        tracing::warn!("Koda's host didn't stop in time; stopping it by force");
        host.abort();
    }
}

/// Why a request failed.
#[derive(Debug)]
pub enum RequestError {
    /// The host has stopped.
    Closed {
        /// The method.
        method: &'static str,
    },
    /// Koda answered with an error.
    Server {
        /// The method.
        method: &'static str,
        /// Koda's error.
        error: ErrorObject,
    },
    /// The parameters wouldn't encode: a bug in the caller's types.
    Encode {
        /// The method.
        method: &'static str,
        /// What serde said.
        source: serde_json::Error,
    },
    /// The response didn't fit the method's type: client and server disagree.
    Decode {
        /// The method.
        method: &'static str,
        /// What serde said.
        source: serde_json::Error,
    },
    /// The config file couldn't be read, or isn't valid: the host didn't
    /// start.
    Config(koda_config::ConfigError),
    /// Koda's database couldn't be opened: the host didn't start.
    Database(String),
    /// The shared server couldn't be reached (`koda serve`'s socket).
    Connect(String),
    /// The agent the config names (`agent`, `--agent`) couldn't be
    /// loaded: the host didn't start.
    Agent(String),
}

impl fmt::Display for RequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed { method } => write!(f, "{method}: Koda's host has stopped"),
            Self::Server { method, error } => write!(f, "{method} failed: {error}"),
            Self::Encode { method, source } => {
                write!(f, "{method}: params didn't encode: {source}")
            }
            Self::Decode { method, source } => {
                write!(f, "{method}: response didn't decode: {source}")
            }
            Self::Config(error) => error.fmt(f),
            Self::Database(error) => write!(f, "couldn't open Koda's database: {error}"),
            Self::Connect(error) => write!(f, "couldn't reach koda serve: {error}"),
            Self::Agent(error) => error.fmt(f),
        }
    }
}

/// No `source`: each message holds its cause's already, and `koda` prints
/// an error with every cause under it, so it would say one twice.
impl std::error::Error for RequestError {}

#[cfg(test)]
mod tests {
    use super::*;
    use koda_config::ConfigError;
    use koda_protocol::rpc::codes;

    /// `koda` prints an error with every cause under it, so no cause may
    /// say again what the message above it said.
    #[test]
    fn an_error_is_told_once() {
        let method = "thread/start";
        for error in [
            RequestError::Server {
                method,
                error: ErrorObject::new(codes::INVALID_REQUEST, "unknown provider"),
            },
            RequestError::Decode {
                method,
                source: serde_json::from_str::<u8>("x").unwrap_err(),
            },
            RequestError::Config(ConfigError::Override("-c modle: unknown".into())),
            RequestError::Config(ConfigError::Io {
                path: "config.toml".into(),
                error: std::io::Error::other("the disk is gone"),
            }),
        ] {
            let message = error.to_string();
            assert_eq!(format!("{:#}", anyhow::Error::from(error)), message);
        }
    }
}
