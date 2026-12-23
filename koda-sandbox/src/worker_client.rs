//! Host-side client for the `koda-fs-worker` process (Phase 2c of #934).
//!
//! [`WorkerClient`] owns a spawned worker and communicates with it using the
//! length-prefixed JSON protocol defined in [`crate::ipc`]: over its stdin and
//! stdout for the one `Write` and `Edit` use
//! ([`WorkerClient::spawn_sandboxed`]), over a Unix domain socket for the
//! pool's.
//!
//! ## Lifecycle, over a socket
//!
//! ```text
//! WorkerClient::spawn()
//!   │
//!   ├─ generate unique socket path (/tmp/koda-fs-worker-<pid>-<n>.sock)
//!   ├─ spawn koda-fs-worker --socket <path>
//!   ├─ read "ready\n" from child stdout  (≤ 5 s)
//!   ├─ connect UnixStream to path
//!   └─ ready to serve requests
//!
//! client.request(&req) → FsResult<Response>
//!   ├─ write_message (length-prefixed JSON)
//!   └─ read_message  (length-prefixed JSON)
//!
//! Drop(WorkerClient)
//!   ├─ kill the child process, and in the sandbox the group it leads
//!   └─ remove socket file
//! ```
//!
//! ## Why Unix sockets for the pool?
//!
//! 1. **Bidirectional framing** — no fighting over stdout between the
//!    readiness signal and IPC messages.
//! 2. **Per-slot pool** (Phase 4) — the pool can hold
//!    `WorkerClient`s and hand them to callers without restarting the
//!    binary.
//! 3. **Buffer size** — the kernel socket buffer doesn't add a pipe
//!    capacity constraint.
//!
//! ## Binary discovery
//!
//! Tests find the binary via `CARGO_BIN_EXE_koda-fs-worker` (set by
//! Cargo). An installed Koda has no such binary: it runs the worker itself
//! ([`sandboxed_worker_command`]).

use crate::fs::FsError;
use crate::ipc::{Request, Response, read_message, write_message};
use crate::policy::SandboxPolicy;
use crate::proxy::{ProxyHandle, ca_bundle_for_policy, proxy_env_vars};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tracing::debug;

// ── Socket-path generation ────────────────────────────────────────────────

static SLOT_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_socket_path() -> PathBuf {
    let n = SLOT_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    std::env::temp_dir().join(format!("koda-fs-worker-{pid}-{n}.sock"))
}

// ── Binary discovery ────────────────────────────────────────────────

/// Test-only override for the worker binary path. Set via
/// [`set_worker_binary_for_tests`] from a test setup helper; takes
/// precedence over env-var lookup in `worker_binary` (private).
///
/// **#1109 F1**: replaces `unsafe { std::env::set_var }` in test
/// helpers (UB in Rust 2024 if any other thread reads env
/// concurrently). [`OnceLock`](std::sync::OnceLock) gives us "set
/// once at process startup" semantics without locks or unsafe.
static WORKER_BIN_OVERRIDE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Set the worker binary path used internally by `worker_binary`.
/// Idempotent: after the first successful call, subsequent calls are
/// silently ignored (matches the "set once per process" semantics
/// tests need).
///
/// Intended for test setup helpers. Production code uses env-var or
/// sibling discovery.
pub fn set_worker_binary_for_tests(path: PathBuf) {
    let _ = WORKER_BIN_OVERRIDE.set(path);
}

/// Locate the `koda-fs-worker` binary.
///
/// Resolution order:
/// 1. [`set_worker_binary_for_tests`] override (test-only).
/// 2. `KODA_FS_WORKER_BIN` env var (explicit override; legacy entry
///    point, preserved for backward compatibility).
/// 3. `CARGO_BIN_EXE_koda-fs-worker` env var (set by Cargo for
///    integration tests — NOT available in `#[cfg(test)]` unit tests).
/// 4. Sibling of the current executable (production install).
fn worker_binary() -> Result<PathBuf> {
    if let Some(p) = WORKER_BIN_OVERRIDE.get() {
        return Ok(p.clone());
    }
    if let Ok(p) = std::env::var("KODA_FS_WORKER_BIN") {
        return Ok(PathBuf::from(p));
    }
    if let Ok(p) = std::env::var("CARGO_BIN_EXE_koda-fs-worker") {
        return Ok(PathBuf::from(p));
    }
    let mut p = std::env::current_exe().context("can't locate koda executable")?;
    p.set_file_name("koda-fs-worker");
    if p.exists() {
        return Ok(p);
    }
    bail!(
        "koda-fs-worker not found next to {}; set KODA_FS_WORKER_BIN to override",
        p.display()
    )
}

/// How to start the worker inside the kernel sandbox: a program and its
/// arguments.
///
/// Resolution order:
///
/// 1. An explicit binary: [`set_worker_binary_for_tests`],
///    `KODA_FS_WORKER_BIN`, or `CARGO_BIN_EXE_koda-fs-worker` (this crate's
///    integration tests). It serves stdin and stdout when given no
///    arguments.
/// 2. The running executable, when its `main` called
///    [`crate::dispatch_helpers`], with [`crate::worker::FS_WORKER_ARG1`]:
///    an installed Koda runs the worker itself, as Codex's binary runs its
///    filesystem helper. The release archives and `cargo install koda-cli`
///    carry only `koda`.
/// 3. The standalone `koda-fs-worker` next to the running executable, or in
///    Cargo's profile directory for a test binary of another crate.
pub fn sandboxed_worker_command() -> Result<(PathBuf, Vec<&'static str>)> {
    let explicit = WORKER_BIN_OVERRIDE
        .get()
        .cloned()
        .or_else(|| std::env::var_os("KODA_FS_WORKER_BIN").map(PathBuf::from))
        .or_else(|| std::env::var_os("CARGO_BIN_EXE_koda-fs-worker").map(PathBuf::from));
    if let Some(bin) = explicit {
        return Ok((bin, Vec::new()));
    }
    if let Some(exe) = crate::helper_exe() {
        return Ok((exe.to_path_buf(), vec![crate::worker::FS_WORKER_ARG1]));
    }
    let exe = std::env::current_exe().context("can't locate koda executable")?;
    let mut sibling = exe.clone();
    sibling.set_file_name("koda-fs-worker");
    let candidates = std::iter::once(sibling)
        .chain(crate::cargo_profile_dir(&exe).map(|dir| dir.join("koda-fs-worker")));
    for candidate in candidates {
        if candidate.is_file() {
            return Ok((candidate, Vec::new()));
        }
    }
    bail!(
        "koda-fs-worker not found next to {} (build it with `cargo build -p koda-sandbox \
         --bins`, or set KODA_FS_WORKER_BIN)",
        exe.display()
    )
}

/// `arg` quoted for `sh`.
fn shell_quote(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', "'\\''"))
}

// ── WorkerClient ─────────────────────────────────────────────────────────

/// Owns a live `koda-fs-worker` subprocess and the Unix-socket
/// connection to it.
///
/// Only one request can be in flight at a time — callers must serialize
/// access. [`crate::fs::SandboxedFileSystem`] does this via an
/// `Arc<tokio::sync::Mutex<WorkerClient>>`.
pub struct WorkerClient {
    child: Child,
    /// The socket of a worker spawned with `--socket`; `None` for one that
    /// talks over its pipes ([`Self::spawn_sandboxed`]).
    socket_path: Option<PathBuf>,
    reader: Box<dyn AsyncRead + Unpin + Send>,
    writer: Box<dyn AsyncWrite + Unpin + Send>,
    /// A request was sent and its answer not read: the caller's future was
    /// dropped mid-request (a cancelled tool call). The next answer on the
    /// wire would be that one's, so the client refuses further requests and
    /// the caller starts another worker.
    in_flight: bool,
}

impl WorkerClient {
    /// Spawn a fresh worker and wait for it to signal readiness.
    ///
    /// Blocks the current async task for up to 5 seconds waiting for
    /// the worker to bind its socket and write "ready\n" to stdout.
    pub async fn spawn() -> Result<Self> {
        Self::spawn_inner(None, None).await
    }

    /// Spawn a worker with write-policy enforcement.
    ///
    /// Passes `--root <writable_root>` and the serialized `policy`
    /// (via `KODA_FS_WORKER_POLICY`) to the binary. Every `Write` and
    /// `Edit` request will be validated against the root and policy
    /// before touching the filesystem.
    ///
    /// Use this for production slots; use [`spawn`](Self::spawn) only
    /// for tests and the `--no-sandbox` escape hatch.
    pub async fn spawn_with_policy(writable_root: PathBuf, policy: &SandboxPolicy) -> Result<Self> {
        Self::spawn_inner(Some((writable_root, policy)), None).await
    }

    /// Spawn a worker with write-policy enforcement *and* proxy env injection.
    ///
    /// Same as [`spawn_with_policy`](Self::spawn_with_policy), plus pipes the
    /// proxy env-var bouquet (see [`crate::proxy::proxy_env_vars`]) into the
    /// worker subprocess so anything *it* execs (e.g. via `Bash` tool) inherits
    /// `HTTPS_PROXY` and friends.
    ///
    /// `proxy` may be `None` — then this is exactly equivalent to
    /// [`spawn_with_policy`](Self::spawn_with_policy). The CA-bundle path is sourced from
    /// `policy.net.mitm.ca_bundle` (if any).
    ///
    /// ## Fail-open caller pattern
    ///
    /// If `proxy` is `None` because the user's external proxy failed to
    /// start, callers should `warn!` and proceed — the worker still works,
    /// just without egress restrictions. See [`crate::proxy::ExternalProxy::spawn`]
    /// docs for the full contract.
    pub async fn spawn_with_policy_and_proxy(
        writable_root: PathBuf,
        policy: &SandboxPolicy,
        proxy: Option<&ProxyHandle>,
    ) -> Result<Self> {
        let env = proxy.map(|p| {
            // CA bundle preference: explicit `ProxyHandle::ca_bundle()` (3b
            // built-in proxy will set this) wins over the policy.
            let ca = p.ca_bundle().or_else(|| ca_bundle_for_policy(&policy.net));
            proxy_env_vars(p.port, ca)
        });
        Self::spawn_inner(Some((writable_root, policy)), env).await
    }

    /// Shared spawn logic. `policy_args` being `None` → no `--root`/policy env.
    /// `extra_env`, when `Some`, is appended to the worker's process env
    /// (used by Phase 3a to inject the proxy bouquet).
    async fn spawn_inner(
        policy_args: Option<(PathBuf, &SandboxPolicy)>,
        extra_env: Option<Vec<(String, String)>>,
    ) -> Result<Self> {
        let socket_path = unique_socket_path();
        let bin = worker_binary()?;

        let mut cmd = Command::new(&bin);
        cmd.arg("--socket")
            .arg(&socket_path)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit());

        if let Some((ref root, policy)) = policy_args {
            cmd.arg("--root").arg(root);
            let policy_json =
                serde_json::to_string(policy).context("serialize SandboxPolicy for worker env")?;
            cmd.env("KODA_FS_WORKER_POLICY", policy_json);
        }

        if let Some(env) = extra_env {
            cmd.envs(env);
        }
        crate::descriptors::stdio_only(&mut cmd);

        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawn {}", bin.display()))?;

        // Wait for the worker to bind and signal "ready\n".
        let stdout = child.stdout.take().expect("stdout piped");
        let mut lines = BufReader::new(stdout).lines();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(line) = lines.next_line().await? {
                if line.trim() == "ready" {
                    return Ok::<_, std::io::Error>(());
                }
            }
            Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "worker exited before signalling ready",
            ))
        })
        .await
        .context("worker readiness timeout (5 s)")?
        .context("reading worker stdout")?;
        drop(lines); // release stdout handle

        // Connect to the Unix socket the worker just bound.
        let stream = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            UnixStream::connect(&socket_path),
        )
        .await
        .context("Unix socket connect timeout (2 s)")?
        .context("UnixStream::connect")?;

        let (r, writer) = tokio::io::split(stream);
        let reader = BufReader::new(r);

        debug!("worker_client: connected to {}", socket_path.display());

        Ok(Self {
            child,
            socket_path: Some(socket_path),
            reader: Box::new(reader),
            writer: Box::new(writer),
            in_flight: false,
        })
    }

    /// Spawn a worker inside the kernel sandbox, under `policy` for a
    /// project at `project_root`, talking over its stdin and stdout.
    ///
    /// This is Codex's filesystem helper (`fs_sandbox.rs`): the helper
    /// process is wrapped by the same sandbox as a command, so the kernel
    /// checks every path a write touches when it touches it: the parent
    /// folders `create_dir_all` makes, the temp file and the rename. A
    /// check made in Koda's own process beforehand can't hold once another
    /// process swaps a folder on the way for a link to somewhere else.
    ///
    /// The worker has no network (`net.offline`), and gets none of the
    /// session's proxy variables: it only touches files. Pipes rather than
    /// a socket, as Codex's helper uses, because a socket file in the temp
    /// folder would need the sandbox to let the worker bind it. Unlike
    /// Codex's helper, which runs one request and exits, the worker serves
    /// requests until the client is dropped, so one start serves a whole
    /// session's writes under one policy.
    ///
    /// Answers a [`Request::Ping`] before returning, so a worker the
    /// sandbox or the system refused to start is an error here.
    pub async fn spawn_sandboxed(project_root: &Path, policy: &SandboxPolicy) -> Result<Self> {
        let (program, args) = sandboxed_worker_command()?;
        let mut words = vec![shell_quote(&program.to_string_lossy())];
        words.extend(args.iter().map(|arg| shell_quote(arg)));
        let command = format!("exec {}", words.join(" "));

        let mut policy = policy.clone();
        policy.net.offline = true;
        let req = crate::SandboxTransformRequest {
            command: &command,
            project_root,
            policy: &policy,
            proxy_port: None,
            loopback: &crate::Loopback::default(),
        };
        let mut cmd = crate::current_runtime()
            .transform(req)
            .context("set up the sandbox for the file worker")?
            .command;
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        crate::process_group::isolate(&mut cmd);
        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawn the file worker {}", program.display()))?;

        // What the sandbox or the worker says goes to the log, not to the
        // terminal a TUI draws on.
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::warn!("file worker: {line}");
                }
            });
        }
        let stdin = child.stdin.take().context("worker stdin")?;
        let stdout = child.stdout.take().context("worker stdout")?;
        let mut client = Self {
            child,
            socket_path: None,
            reader: Box::new(BufReader::new(stdout)),
            writer: Box::new(stdin),
            in_flight: false,
        };
        let pong = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            client.request(&Request::Ping),
        )
        .await
        .context("the file worker didn't answer within 10 s")?
        .map_err(|e| anyhow::anyhow!("the file worker didn't start: {e}"))?;
        if pong != Response::Pong {
            bail!("the file worker answered {pong:?} to a ping");
        }
        Ok(client)
    }

    /// The process started for this worker, while it isn't reaped. In the
    /// sandbox it leads the worker's session and group, and on Linux it is
    /// bwrap.
    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    /// Path of the Unix socket this client is connected to, `None` for a
    /// worker on pipes.
    ///
    /// Exposed for tests that need to verify socket cleanup on drop.
    pub fn socket_path(&self) -> Option<&Path> {
        self.socket_path.as_deref()
    }

    /// Send one request and receive one response.
    ///
    /// Callers must not pipeline — wait for the response before
    /// sending the next request. `SandboxedFileSystem` enforces
    /// this via the mutex.
    pub async fn request(&mut self, req: &Request) -> Result<Response, FsError> {
        if self.in_flight {
            return Err(FsError::Transport {
                message: "an earlier request was dropped before its answer came".into(),
            });
        }
        self.in_flight = true;
        write_message(&mut self.writer, req)
            .await
            .map_err(|e| FsError::Transport {
                message: format!("write: {e}"),
            })?;

        let resp: Response = read_message(&mut self.reader)
            .await
            .map_err(|e| FsError::Transport {
                message: format!("read: {e}"),
            })?
            .ok_or_else(|| FsError::Transport {
                message: "worker closed connection unexpectedly".into(),
            })?;
        self.in_flight = false;

        Ok(resp)
    }
}

impl Drop for WorkerClient {
    fn drop(&mut self) {
        // The whole group, for a worker in the sandbox: under bwrap the
        // child is bwrap, and the worker runs in its fork.
        if let Some(leader) = self.child.id() {
            crate::process_group::kill_group(leader);
        }
        // Best-effort kill — if it fails the OS will reap it anyway
        // when the child handle is dropped.
        let _ = self.child.start_kill();
        if let Some(path) = &self.socket_path {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A request whose caller stopped waiting (a cancelled tool call) leaves
    /// its answer to come on the wire; the client then refuses the next
    /// request rather than hand it that answer, and the caller starts a new
    /// worker. The worker here is a pipe nobody answers on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_dropped_request_retires_the_client() {
        let (ours, _theirs) = tokio::io::duplex(1 << 16);
        let (reader, writer) = tokio::io::split(ours);
        let mut client = WorkerClient {
            child: Command::new("sleep").arg("30").spawn().unwrap(),
            socket_path: None,
            reader: Box::new(reader),
            writer: Box::new(writer),
            in_flight: false,
        };
        // `timeout` polls the request once, which sends it, then gives up.
        let dropped =
            tokio::time::timeout(std::time::Duration::ZERO, client.request(&Request::Ping)).await;
        assert!(dropped.is_err(), "nothing answers, so the request waits");
        let err = client.request(&Request::Ping).await.unwrap_err();
        assert!(
            matches!(err, FsError::Transport { ref message } if message.contains("dropped")),
            "{err}"
        );
    }
}
