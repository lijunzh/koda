//! `command/exec` and its follow-ups, as Codex's app-server serves them
//! (`app-server/src/request_processors/command_exec_processor.rs` and
//! `app-server/src/command_exec.rs`, read at `86581fdabe`), for the desktop
//! app's Terminal pane: a shell in a terminal, its output streamed to the
//! connection that started it, typed into with `command/exec/write`.
//!
//! - **In the sandbox unless asked otherwise,** as Codex's: Koda's sandbox
//!   for the command's folder, as an Auto thread's commands get it (writes
//!   in that folder and the temporary ones; no network, since no thread's
//!   proxy serves it), without the model's two-minute limit.
//!   `sandboxPolicy: {"type": "dangerFullAccess"}` runs it as the user.
//! - **Codex's defaults:** ten seconds unless `timeoutMs` or
//!   `disableTimeout` (exit code 124 when the limit stops it), and 1 MiB of
//!   each stream.
//! - **One connection's:** a `processId` names a process on the connection
//!   that started it, and [`CommandExecs::stop_all`] stops them all when it
//!   closes.

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use koda_protocol::command_exec::{
    CommandExecEmptyResponse, CommandExecOutputDeltaNotification, CommandExecOutputStream,
    CommandExecParams, CommandExecResizeParams, CommandExecResponse, CommandExecTerminateParams,
    CommandExecWriteParams,
};
use koda_protocol::rpc::{ErrorObject, codes};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// Codex's default time limit (`DEFAULT_EXEC_COMMAND_TIMEOUT_MS`).
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// Codex's default cap per stream (`DEFAULT_OUTPUT_BYTES_CAP`).
const DEFAULT_CAP: usize = 1024 * 1024;
/// Codex's exit code for a command its time limit stopped.
const TIMED_OUT: i32 = 124;
/// How long the output may still come after the command has exited.
const DRAIN: Duration = Duration::from_millis(300);

/// Sends one JSON line (a notification) to the connection.
pub(crate) type Send = Arc<dyn Fn(String) + std::marker::Send + Sync>;

/// Where a process's typing goes.
enum Input {
    /// The terminal's near end.
    Terminal(std::fs::File),
    /// Its stdin, while it is open.
    Pipe(Option<tokio::process::ChildStdin>),
}

struct Process {
    /// Its typing and resizes, carried out one after another in the order
    /// the connection sent them, as Codex runs one process's requests in
    /// order. A stop doesn't queue: it mustn't wait behind typing.
    queue: tokio::sync::mpsc::UnboundedSender<Job>,
    /// Whether it runs in a terminal.
    tty: bool,
    /// The group leader (a terminal's session leader), for stopping it and
    /// what it started.
    pid: u32,
}

impl Process {
    /// Kill it and what it started: a terminal's whole session, as closing a
    /// terminal hangs up everything in it, else its group.
    fn kill(&self) {
        kill_started(self.pid, self.tty);
    }
}

/// Kill the command `pid` leads and what it started: in a terminal (`tty`),
/// every process in its session, else its group. A terminal's shell with job
/// control puts each job in a group of its own, and itself too when it
/// isn't the session's leader (Linux's `sh -c`, bwrap), so the leader's
/// group alone left the Terminal's shell running after Close Terminal while
/// a command ran in it, and a job it had started (`server &`) on every
/// platform ([`koda_sandbox::process_group::kill_session`]).
fn kill_started(pid: u32, tty: bool) {
    if tty {
        koda_sandbox::process_group::kill_session(pid);
    } else {
        koda_sandbox::process_group::kill_group(pid);
    }
}

/// What a process's queue carries.
enum Change {
    Write { bytes: Vec<u8>, close: bool },
    Resize { cols: u16, rows: u16 },
}

struct Job {
    change: Change,
    done: tokio::sync::oneshot::Sender<Result<CommandExecEmptyResponse, ErrorObject>>,
}

/// A write or resize in a process's queue: [`Queued::answer`] waits for it.
pub(crate) struct Queued(
    tokio::sync::oneshot::Receiver<Result<CommandExecEmptyResponse, ErrorObject>>,
);

impl Queued {
    pub(crate) async fn answer(self) -> Result<CommandExecEmptyResponse, ErrorObject> {
        self.0
            .await
            .unwrap_or_else(|_| Err(failed("it exited before this was done")))
    }
}

/// Carry out a process's queue in order until nothing can add to it.
async fn serve_queue(
    mut input: Input,
    terminal: Option<OwnedFd>,
    mut jobs: tokio::sync::mpsc::UnboundedReceiver<Job>,
) {
    while let Some(Job { change, done }) = jobs.recv().await {
        let result = match change {
            Change::Write { bytes, close } => write_input(&mut input, bytes, close).await,
            Change::Resize { cols, rows } => match &terminal {
                Some(terminal) => koda_sandbox::pty::resize(terminal, cols, rows)
                    .map_err(|e| failed(format!("couldn't resize it: {e}"))),
                None => Err(invalid("only a command in a terminal (tty) has a size")),
            },
        };
        let _ = done.send(result.map(|()| CommandExecEmptyResponse {}));
    }
}

/// Type `bytes` into it; `close` ends a pipe's input.
async fn write_input(input: &mut Input, bytes: Vec<u8>, close: bool) -> Result<(), ErrorObject> {
    match input {
        Input::Terminal(terminal) => {
            if close {
                return Err(invalid(
                    "a terminal's input closes with Ctrl+D, not closeStdin",
                ));
            }
            // A blocking write, off the async threads: a command that
            // doesn't read can fill the terminal.
            let mut file = terminal
                .try_clone()
                .map_err(|e| failed(format!("couldn't type into it: {e}")))?;
            tokio::task::spawn_blocking(move || file.write_all(&bytes))
                .await
                .map_err(|e| failed(e.to_string()))?
                .map_err(|e| failed(format!("couldn't type into it: {e}")))
        }
        Input::Pipe(pipe) => {
            let Some(stdin) = pipe.as_mut() else {
                return Err(invalid("its input is closed, or wasn't streamed"));
            };
            stdin
                .write_all(&bytes)
                .await
                .map_err(|e| failed(format!("couldn't type into it: {e}")))?;
            if close {
                *pipe = None;
            }
            Ok(())
        }
    }
}

/// One connection's processes.
#[derive(Default)]
pub(crate) struct CommandExecs {
    processes: Mutex<HashMap<String, Arc<Process>>>,
    /// Those the client gave no `processId`, by process id: it can't name them,
    /// and they stop with the connection all the same.
    unnamed: Mutex<HashMap<u32, Arc<Process>>>,
    /// The config file a command's sandbox settings come from: the
    /// server's. `None` (a test's `default()`) for the one in the
    /// environment's Koda folder.
    config_file: Option<koda_config::ConfigFile>,
}

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}

fn failed(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INTERNAL_ERROR, message.into())
}

/// `argv` as one shell command line, each word quoted.
fn shell_line(argv: &[String]) -> String {
    argv.iter()
        .map(|word| format!("'{}'", word.replace('\'', "'\\''")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether the client asked to run outside the sandbox: Codex's
/// `dangerFullAccess`, the one policy Koda takes.
fn outside_sandbox(policy: Option<&serde_json::Value>) -> Result<bool, ErrorObject> {
    match policy {
        None => Ok(false),
        Some(value) if value["type"] == "dangerFullAccess" => Ok(true),
        Some(_) => Err(invalid(
            "command/exec takes only sandboxPolicy {\"type\": \"dangerFullAccess\"}; \
             without it the command runs in Koda's sandbox",
        )),
    }
}

impl CommandExecs {
    /// Commands whose sandbox settings come from `file`.
    pub(crate) fn with_config_file(file: koda_config::ConfigFile) -> Self {
        Self {
            config_file: Some(file),
            ..Self::default()
        }
    }

    /// `[sandbox] allow_local_binding` in the config file, read as each
    /// command starts, as each thread reads it when it opens: what a
    /// thread opened now would have, the config file's, since a command
    /// here belongs to no thread. Codex's `command/exec` likewise takes
    /// its sandbox from the server's config. No when the file can't be
    /// read, as a thread that can't read it opens without.
    fn allow_local_binding(&self) -> bool {
        let file = match &self.config_file {
            Some(file) => Some(file.clone()),
            None => koda_config::config_dir()
                .ok()
                .map(|dir| koda_config::ConfigFile::in_dir(&dir)),
        };
        file.and_then(|file| file.load().ok())
            .and_then(|loaded| loaded.config.sandbox.allow_local_binding)
            .unwrap_or(false)
    }

    fn get(&self, id: &str) -> Result<Arc<Process>, ErrorObject> {
        self.processes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
            .ok_or_else(|| invalid(format!("no process {id} on this connection")))
    }

    /// Run `params`; answered once it has exited. Output it streams goes
    /// out through `send` before the answer.
    #[cfg(test)]
    pub(crate) async fn exec(
        self: &Arc<Self>,
        params: CommandExecParams,
        send: Send,
    ) -> Result<CommandExecResponse, ErrorObject> {
        self.start(params, send)?.finish().await
    }

    /// Start `params`: once this returns, its `processId` names it, so a
    /// `command/exec/write` read after the request finds it, as Codex's
    /// registers the process before the request's work goes on in the
    /// background. [`Running::finish`] waits for it to exit.
    pub(crate) fn start(
        self: &Arc<Self>,
        params: CommandExecParams,
        send: Send,
    ) -> Result<Running, ErrorObject> {
        let ExecPlan {
            id,
            limit,
            cap,
            cwd,
            unsandboxed,
        } = ExecPlan::check(&params)?;
        if let Some(id) = &id
            && self
                .processes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains_key(id)
        {
            return Err(invalid(format!("process {id} is already running")));
        }

        // A terminal is opened before the sandbox is entered, as for Bash.
        let pty = open_terminal(&params)?;
        let mut cmd = self.command(&params, &cwd, unsandboxed, pty.as_ref())?;
        for (name, value) in params.env.iter().flatten() {
            match value {
                Some(value) => cmd.env(name, value),
                None => cmd.env_remove(name),
            };
        }
        cmd.kill_on_drop(true);

        let (controller, input) = match pty {
            Some((pty, _)) => {
                koda_sandbox::pty::attach(&mut cmd, &pty.terminal)
                    .map_err(|e| failed(format!("no terminal: {e}")))?;
                let writer = pty
                    .controller
                    .try_clone()
                    .map_err(|e| failed(e.to_string()))?;
                (
                    Some((pty.controller, pty.terminal)),
                    Input::Terminal(writer.into()),
                )
            }
            None => {
                cmd.stdin(if params.stream_stdin {
                    std::process::Stdio::piped()
                } else {
                    std::process::Stdio::null()
                })
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
                koda_sandbox::process_group::isolate(&mut cmd);
                (None, Input::Pipe(None))
            }
        };
        let mut child = cmd
            .spawn()
            .map_err(|e| failed(format!("couldn't start it: {e}")))?;
        let pid = child.id().unwrap_or_default();
        let input = match input {
            Input::Pipe(_) => Input::Pipe(child.stdin.take()),
            terminal => terminal,
        };
        // The command has its end of the terminal now; ours closes, so the
        // output ends when the command's last holder of it does.
        let (resize_fd, reader) = match controller {
            Some((controller, terminal)) => {
                drop(terminal);
                let resize_fd = controller.try_clone().ok();
                (resize_fd, Some(std::fs::File::from(controller)))
            }
            None => (None, None),
        };
        let (queue, jobs) = tokio::sync::mpsc::unbounded_channel();
        let tty = resize_fd.is_some();
        tokio::spawn(serve_queue(input, resize_fd, jobs));
        let process = Arc::new(Process { queue, tty, pid });
        match &id {
            Some(id) => self
                .processes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(id.clone(), Arc::clone(&process)),
            None => self
                .unnamed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(pid, Arc::clone(&process)),
        };

        let stream = params.tty || params.stream_stdout_stderr;
        let readers = spawn_readers(&mut child, reader, id.as_ref(), &send, stream, cap);
        Ok(Running {
            execs: Arc::clone(self),
            id,
            child,
            pid,
            limit,
            readers,
            stream,
            process,
        })
    }

    /// The command to run: unsandboxed if the request says so, else in
    /// Koda's sandbox with no network.
    fn command(
        &self,
        params: &CommandExecParams,
        cwd: &std::path::Path,
        unsandboxed: bool,
        pty: Option<&(koda_sandbox::pty::Pty, PathBuf)>,
    ) -> Result<tokio::process::Command, ErrorObject> {
        if unsandboxed {
            let mut cmd = tokio::process::Command::new(&params.command[0]);
            cmd.args(&params.command[1..]).current_dir(cwd);
            return Ok(cmd);
        }
        let trust = koda_core::trust::TrustMode::Auto;
        let mut policy = koda_core::sandbox::policy_for_agent(trust, cwd);
        // A person types here: no time limit of the model's.
        policy.limits.wall_time_secs = None;
        // No network, as the Terminal tells its user and as Codex's
        // `command/exec` runs without it unless the config grants it.
        // An Auto policy reaches the network through a thread's
        // proxy; with no proxy here, the sandbox would leave it open.
        policy.net.offline = true;
        // Every local port, both ways, if the config file says so, as
        // a thread's commands get them; a mode's policy alone says no.
        policy.net.allow_local_binding = self.allow_local_binding();
        if let Some((_, device)) = pty {
            policy.fs.terminal = Some(device.clone());
        }
        koda_core::sandbox::build_with_loopback(
            &shell_line(&params.command),
            cwd,
            &trust,
            &policy,
            None,
            None,
            &koda_sandbox::Loopback::default(),
        )
        .map_err(|e| failed(format!("couldn't sandbox the command: {e}")))
    }
}

/// What a `command/exec` request asks for, once checked.
struct ExecPlan {
    id: Option<String>,
    limit: Option<Duration>,
    cap: usize,
    cwd: PathBuf,
    unsandboxed: bool,
}

impl ExecPlan {
    fn check(params: &CommandExecParams) -> Result<Self, ErrorObject> {
        if params.command.is_empty() {
            return Err(invalid("command/exec needs a command"));
        }
        let streaming = params.tty || params.stream_stdin || params.stream_stdout_stderr;
        let id = match (&params.process_id, streaming) {
            (Some(id), _) => Some(id.clone()),
            (None, true) => {
                return Err(invalid(
                    "tty, streamStdin and streamStdoutStderr need a processId",
                ));
            }
            (None, false) => None,
        };
        if params.size.is_some() && !params.tty {
            return Err(invalid("size needs tty"));
        }
        if params.disable_timeout && params.timeout_ms.is_some() {
            return Err(invalid("disableTimeout and timeoutMs can't go together"));
        }
        if params.disable_output_cap && params.output_bytes_cap.is_some() {
            return Err(invalid(
                "disableOutputCap and outputBytesCap can't go together",
            ));
        }
        let limit = match (params.disable_timeout, params.timeout_ms) {
            (true, _) => None,
            (false, Some(ms)) if ms < 0 => return Err(invalid("timeoutMs must not be negative")),
            (false, Some(ms)) => Some(Duration::from_millis(ms as u64)),
            (false, None) => Some(DEFAULT_TIMEOUT),
        };
        let cap = if params.disable_output_cap {
            usize::MAX
        } else {
            params.output_bytes_cap.unwrap_or(DEFAULT_CAP)
        };
        let cwd = match &params.cwd {
            Some(cwd) if std::path::Path::new(cwd).is_absolute() => PathBuf::from(cwd),
            Some(_) => return Err(invalid("cwd must be absolute")),
            None => std::env::current_dir().map_err(|e| failed(e.to_string()))?,
        };
        let unsandboxed = outside_sandbox(params.sandbox_policy.as_ref())?;
        Ok(Self {
            id,
            limit,
            cap,
            cwd,
            unsandboxed,
        })
    }
}

/// A terminal for the command, with its device path, if it asks for one.
fn open_terminal(
    params: &CommandExecParams,
) -> Result<Option<(koda_sandbox::pty::Pty, PathBuf)>, ErrorObject> {
    if !params.tty {
        return Ok(None);
    }
    let pty = koda_sandbox::pty::open().map_err(|e| failed(format!("no terminal: {e}")))?;
    if let Some(size) = params.size {
        koda_sandbox::pty::resize(&pty.controller, size.cols, size.rows)
            .map_err(|e| failed(format!("no terminal size: {e}")))?;
    }
    let device = koda_sandbox::pty::device_path(&pty.terminal)
        .map_err(|e| failed(format!("no terminal: {e}")))?;
    Ok(Some((pty, device)))
}

/// What a pipe has given so far, for the answer.
type Kept = Arc<Mutex<Vec<u8>>>;

/// One of a command's outputs, read until nothing holds it open.
struct Reader {
    kept: Kept,
    task: tokio::task::JoinHandle<()>,
}

/// The output: a terminal's as stdout, else each pipe on its own.
fn spawn_readers(
    child: &mut tokio::process::Child,
    reader: Option<std::fs::File>,
    id: Option<&String>,
    send: &Send,
    stream: bool,
    cap: usize,
) -> Vec<Reader> {
    let mut readers = Vec::new();
    if let Some(reader) = reader {
        let (id, send) = (id.cloned().unwrap_or_default(), Arc::clone(send));
        readers.push(Reader {
            kept: Kept::default(),
            task: tokio::task::spawn_blocking(move || read_terminal(reader, &id, &send, cap)),
        });
    } else {
        for (pipe, which) in [
            (
                child.stdout.take().map(Pipe::Out),
                CommandExecOutputStream::Stdout,
            ),
            (
                child.stderr.take().map(Pipe::Err),
                CommandExecOutputStream::Stderr,
            ),
        ] {
            let Some(pipe) = pipe else { continue };
            let target = stream.then(|| (id.cloned().unwrap_or_default(), Arc::clone(send)));
            let kept = Kept::default();
            readers.push(Reader {
                kept: Arc::clone(&kept),
                task: tokio::spawn(read_pipe(pipe, which, target, cap, kept)),
            });
        }
    }
    readers
}

/// A command [`CommandExecs::start`] started, until it exits.
pub(crate) struct Running {
    execs: Arc<CommandExecs>,
    id: Option<String>,
    child: tokio::process::Child,
    pid: u32,
    limit: Option<Duration>,
    readers: Vec<Reader>,
    stream: bool,
    process: Arc<Process>,
}

impl Running {
    /// Wait for it to exit (or its time limit), then answer.
    pub(crate) async fn finish(self) -> Result<CommandExecResponse, ErrorObject> {
        let Running {
            execs,
            id,
            mut child,
            pid,
            limit,
            readers,
            stream,
            process,
        } = self;
        let status = match limit {
            Some(limit) => match tokio::time::timeout(limit, child.wait()).await {
                Ok(status) => status.ok(),
                Err(_) => {
                    kill_started(pid, process.tty);
                    let _ = child.kill().await;
                    None
                }
            },
            None => child.wait().await.ok(),
        };
        let timed_out = status.is_none();
        // Output still on its way, briefly: something it started may hold
        // the terminal or a pipe open after it has gone.
        let mut outputs = Vec::new();
        for Reader { kept, task } in readers {
            let _ = tokio::time::timeout(DRAIN, task).await;
            let kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
            outputs.push(String::from_utf8_lossy(&kept).into_owned());
        }
        match &id {
            Some(id) => execs
                .processes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(id),
            None => execs
                .unnamed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&pid),
        };
        let exit_code = if timed_out {
            TIMED_OUT
        } else {
            status.and_then(|s| s.code()).unwrap_or(-1)
        };
        let (stdout, stderr) = if stream || process.tty {
            (String::new(), String::new())
        } else {
            let mut outputs = outputs.into_iter();
            (
                outputs.next().unwrap_or_default(),
                outputs.next().unwrap_or_default(),
            )
        };
        Ok(CommandExecResponse {
            exit_code,
            stdout,
            stderr,
        })
    }
}

impl CommandExecs {
    /// `command/exec/write`: queued at once, in the order sent.
    pub(crate) fn write(&self, params: CommandExecWriteParams) -> Result<Queued, ErrorObject> {
        let bytes = match &params.delta_base64 {
            Some(text) => base64::engine::general_purpose::STANDARD
                .decode(text)
                .map_err(|e| invalid(format!("deltaBase64: {e}")))?,
            None => Vec::new(),
        };
        self.queue(
            &params.process_id,
            Change::Write {
                bytes,
                close: params.close_stdin,
            },
        )
    }

    /// `command/exec/resize`: queued at once, after the typing sent before it.
    pub(crate) fn resize(&self, params: CommandExecResizeParams) -> Result<Queued, ErrorObject> {
        self.queue(
            &params.process_id,
            Change::Resize {
                cols: params.size.cols,
                rows: params.size.rows,
            },
        )
    }

    fn queue(&self, id: &str, change: Change) -> Result<Queued, ErrorObject> {
        let process = self.get(id)?;
        let (done, answer) = tokio::sync::oneshot::channel();
        process
            .queue
            .send(Job { change, done })
            .map_err(|_| failed("it exited before this was done"))?;
        Ok(Queued(answer))
    }

    /// `command/exec/terminate`: it and what it started.
    pub(crate) fn terminate(
        &self,
        params: CommandExecTerminateParams,
    ) -> Result<CommandExecEmptyResponse, ErrorObject> {
        self.get(&params.process_id)?.kill();
        Ok(CommandExecEmptyResponse {})
    }

    /// The connection closed: its processes stop.
    pub(crate) fn stop_all(&self) {
        let processes: Vec<_> = self
            .processes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .map(|(_, process)| process)
            .chain(
                self.unnamed
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .drain()
                    .map(|(_, process)| process),
            )
            .collect();
        for process in processes {
            process.kill();
        }
    }
}

enum Pipe {
    Out(tokio::process::ChildStdout),
    Err(tokio::process::ChildStderr),
}

/// The notification for `bytes` of process `id`.
fn delta(id: &str, stream: CommandExecOutputStream, bytes: &[u8], cap_reached: bool) -> String {
    let notification = koda_protocol::ServerNotification::CommandExecOutputDelta(
        CommandExecOutputDeltaNotification {
            process_id: id.to_string(),
            stream,
            delta_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
            cap_reached,
        },
    );
    crate::events::Outgoing::Notification(notification)
        .to_json()
        .unwrap_or_default()
}

/// Stream a terminal's output until it closes (the read fails with `EIO`
/// once nothing holds the command's end).
fn read_terminal(mut reader: std::fs::File, id: &str, send: &Send, cap: usize) {
    let mut buffer = [0u8; 8192];
    let mut sent = 0usize;
    loop {
        let n = match reader.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        if sent >= cap {
            continue;
        }
        let room = cap - sent;
        let piece = &buffer[..n.min(room)];
        sent += piece.len();
        send(delta(id, CommandExecOutputStream::Stdout, piece, n > room));
    }
}

/// Read a pipe: streamed to `target` when given, else into `kept` as it comes:
/// something the command left running may hold the pipe open for good.
async fn read_pipe(
    pipe: Pipe,
    which: CommandExecOutputStream,
    target: Option<(String, Send)>,
    cap: usize,
    kept: Kept,
) {
    let mut reader: Box<dyn tokio::io::AsyncRead + Unpin + std::marker::Send> = match pipe {
        Pipe::Out(out) => Box::new(out),
        Pipe::Err(err) => Box::new(err),
    };
    let mut buffer = [0u8; 8192];
    let mut seen = 0usize;
    loop {
        let n = match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if seen >= cap {
            continue;
        }
        let room = cap - seen;
        let piece = &buffer[..n.min(room)];
        seen += piece.len();
        match &target {
            Some((id, send)) => send(delta(id, which, piece, n > room)),
            None => kept
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(piece),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn collect() -> (Send, Arc<Mutex<Vec<serde_json::Value>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let into = Arc::clone(&seen);
        let send: Send = Arc::new(move |line: String| {
            into.lock()
                .unwrap()
                .push(serde_json::from_str(&line).unwrap());
        });
        (send, seen)
    }

    fn output(seen: &Mutex<Vec<serde_json::Value>>) -> String {
        let bytes: Vec<u8> = seen
            .lock()
            .unwrap()
            .iter()
            .flat_map(|n| {
                base64::engine::general_purpose::STANDARD
                    .decode(n["params"]["deltaBase64"].as_str().unwrap())
                    .unwrap()
            })
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn params(command: &[&str]) -> CommandExecParams {
        CommandExecParams {
            command: command.iter().map(|s| s.to_string()).collect(),
            cwd: Some(std::env::temp_dir().display().to_string()),
            sandbox_policy: Some(serde_json::json!({"type": "dangerFullAccess"})),
            ..Default::default()
        }
    }

    /// What was printed is answered, though something the command left running
    /// holds the pipe.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_output_is_answered_while_a_job_holds_the_pipe() {
        let execs = Arc::new(CommandExecs::default());
        let job = "echo hi; echo no >&2; sleep 30 & exit 0";
        let answer = execs.exec(params(&["sh", "-c", job]), collect().0).await;
        let answer = answer.unwrap();
        assert_eq!(answer.exit_code, 0);
        assert_eq!(
            (answer.stdout.as_str(), answer.stderr.as_str()),
            ("hi\n", "no\n")
        );
    }

    /// A command without a `processId` stops with its connection too.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_without_an_id_stops_with_the_connection() {
        let execs = Arc::new(CommandExecs::default());
        let mut asked = params(&["sleep", "777"]);
        asked.disable_timeout = true;
        let running = execs.start(asked, collect().0).unwrap();
        execs.stop_all();
        let ended = tokio::time::timeout(Duration::from_secs(30), running.finish());
        assert_eq!(ended.await.expect("it goes on").unwrap().exit_code, -1);
    }

    #[test]
    fn words_are_quoted_for_the_shell() {
        let line = shell_line(&["printf".into(), "it's %s".into(), "a b".into()]);
        assert_eq!(line, "'printf' 'it'\\''s %s' 'a b'");
    }

    #[test]
    fn only_codexs_full_access_is_taken() {
        assert!(!outside_sandbox(None).unwrap());
        assert!(outside_sandbox(Some(&serde_json::json!({"type": "dangerFullAccess"}))).unwrap());
        assert!(outside_sandbox(Some(&serde_json::json!({"type": "readOnly"}))).is_err());
    }

    /// A sandboxed command has no network, as the Terminal says: it can't
    /// even reach a server listening on this machine. It had an Auto
    /// thread's policy without a thread's proxy, which left the network
    /// open.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_sandboxed_command_has_no_network() {
        if !koda_core::sandbox::is_available() {
            koda_sandbox::skip_test(format_args!("needs the kernel sandbox"));
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // A config file without `allow_local_binding`, not the user's.
        let home = tempfile::tempdir().unwrap();
        let execs = Arc::new(CommandExecs::with_config_file(
            koda_config::ConfigFile::in_dir(home.path()),
        ));
        let (send, _) = collect();
        let script = format!(
            "import socket; socket.create_connection(('127.0.0.1', {port}), timeout=5); \
             print('connected')"
        );
        let mut p = params(&["python3", "-c", &script]);
        p.sandbox_policy = None;
        // A folder of its own: the shared temp folder is no project, and bwrap
        // won't start where the paths it protects (`.git`) can't be bound.
        let cwd = tempfile::tempdir().unwrap();
        p.cwd = Some(cwd.path().display().to_string());
        let answer = execs.exec(p, send).await.unwrap();
        assert!(!answer.stdout.contains("connected"), "{answer:?}");
        // macOS refuses the connection; on Linux the command's network is
        // its own, where nothing listens on the port.
        assert!(
            [
                "Operation not permitted",
                "Network is unreachable",
                "Connection refused"
            ]
            .iter()
            .any(|reason| answer.stderr.contains(reason)),
            "{answer:?}"
        );
    }

    /// `[sandbox] allow_local_binding` in the config file reaches the
    /// Terminal's sandboxed shell, as it reaches a thread's commands: a
    /// command can start a server on 127.0.0.1 and connect to it. The
    /// Terminal's sandbox was built from the mode alone, which since the
    /// setting became each thread's always said no. macOS only: on Linux
    /// each command has its own loopback, which it can always use.
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_config_files_local_ports_reach_a_sandboxed_command() {
        if !koda_core::sandbox::is_available() {
            koda_sandbox::skip_test(format_args!("needs the kernel sandbox"));
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let file = koda_config::ConfigFile::in_dir(home.path());
        let script = "import socket\n\
s = socket.socket()\n\
s.bind(('127.0.0.1', 0))\n\
s.listen(1)\n\
socket.create_connection(s.getsockname(), timeout=5)\n\
print('connected')";
        for allow in [true, false] {
            std::fs::write(
                file.path(),
                format!("[sandbox]\nallow_local_binding = {allow}\n"),
            )
            .unwrap();
            let execs = Arc::new(CommandExecs::with_config_file(file.clone()));
            let (send, _) = collect();
            let mut p = params(&["python3", "-c", script]);
            p.sandbox_policy = None;
            p.cwd = Some(home.path().display().to_string());
            let answer = execs.exec(p, send).await.unwrap();
            assert_eq!(
                answer.stdout.contains("connected"),
                allow,
                "allow_local_binding = {allow}: {answer:?}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_buffered_command_answers_with_its_output_and_code() {
        let execs = Arc::new(CommandExecs::default());
        let (send, _) = collect();
        let answer = execs
            .exec(
                params(&["sh", "-c", "printf out; printf err >&2; exit 3"]),
                send,
            )
            .await
            .unwrap();
        assert_eq!(
            (
                answer.exit_code,
                answer.stdout.as_str(),
                answer.stderr.as_str()
            ),
            (3, "out", "err")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_time_limit_stops_it_with_codexs_code() {
        let execs = Arc::new(CommandExecs::default());
        let (send, _) = collect();
        let mut p = params(&["sleep", "5"]);
        p.timeout_ms = Some(100);
        assert_eq!(execs.exec(p, send).await.unwrap().exit_code, TIMED_OUT);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_terminal_streams_takes_typing_resizes_and_stops() {
        let execs = Arc::new(CommandExecs::default());
        let (send, seen) = collect();
        let mut p = params(&["sh", "-c", "stty size; read line; echo got:$line; sleep 30"]);
        p.process_id = Some("t1".into());
        p.tty = true;
        p.disable_timeout = true;
        p.size = Some(koda_protocol::command_exec::CommandExecTerminalSize {
            rows: 33,
            cols: 101,
        });
        let running = {
            let execs = Arc::clone(&execs);
            tokio::spawn(async move { execs.exec(p, send).await })
        };
        let wait_for = |text: &'static str| {
            let seen = Arc::clone(&seen);
            async move {
                for _ in 0..200 {
                    if output(&seen).contains(text) {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                panic!("never saw {text:?} in {:?}", output(&seen));
            }
        };
        wait_for("33 101").await;
        execs
            .resize(CommandExecResizeParams {
                process_id: "t1".into(),
                size: koda_protocol::command_exec::CommandExecTerminalSize { rows: 10, cols: 40 },
            })
            .unwrap()
            .answer()
            .await
            .unwrap();
        execs
            .write(CommandExecWriteParams {
                process_id: "t1".into(),
                delta_base64: Some(base64::engine::general_purpose::STANDARD.encode("hello\n")),
                close_stdin: false,
            })
            .unwrap()
            .answer()
            .await
            .unwrap();
        wait_for("got:hello").await;
        execs
            .terminate(CommandExecTerminateParams {
                process_id: "t1".into(),
            })
            .unwrap();
        let answer = tokio::time::timeout(Duration::from_secs(5), running)
            .await
            .expect("it stopped")
            .unwrap()
            .unwrap();
        assert_ne!(answer.exit_code, 0);
        assert!(execs.get("t1").is_err(), "it was forgotten");
    }

    /// Closing a terminal stops its shell and all it started, though the
    /// shell's job control put each in a group of its own: the shell, which
    /// doesn't lead the session here (as under Linux's `sh -c` and bwrap),
    /// the command running in the foreground, and a job in the background.
    /// Only the leader's group was killed: the shell lived on for good on
    /// Linux (the likely cause of the app's thread-panes test failing now
    /// and then: its Close Terminal can land while `clear` runs), and the
    /// job on every platform.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn closing_a_terminal_stops_its_shell_and_every_job() {
        let execs = Arc::new(CommandExecs::default());
        let (send, seen) = collect();
        // `; true`: sh waits for bash instead of becoming it.
        let mut p = params(&["sh", "-c", "bash --norc --noprofile -i; true"]);
        p.process_id = Some("t3".into());
        p.tty = true;
        p.disable_timeout = true;
        let running = execs.start(p, send).unwrap();
        // The number printed after `tag`, once it has been.
        let printed = |tag: &'static str| {
            let seen = Arc::clone(&seen);
            async move {
                for _ in 0..500 {
                    let text = output(&seen);
                    let found = text.match_indices(tag).find_map(|(at, _)| {
                        let digits: String = text[at + tag.len()..]
                            .chars()
                            .take_while(char::is_ascii_digit)
                            .collect();
                        digits.parse::<u32>().ok()
                    });
                    if let Some(pid) = found {
                        return pid;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                panic!("never saw {tag:?} in {:?}", output(&seen));
            }
        };
        let typed = |text: &str| {
            execs.write(CommandExecWriteParams {
                process_id: "t3".into(),
                delta_base64: Some(base64::engine::general_purpose::STANDARD.encode(text)),
                close_stdin: false,
            })
        };
        // 81411 and 81412 s: no other test sleeps that long.
        typed("echo shell-$$; sleep 81411 & echo job-$!\n")
            .unwrap()
            .answer()
            .await
            .unwrap();
        let shell = printed("shell-").await;
        let job = printed("job-").await;
        typed("sh -c 'echo fg-$$; exec sleep 81412'\n")
            .unwrap()
            .answer()
            .await
            .unwrap();
        let foreground = printed("fg-").await;
        assert_ne!(
            koda_sandbox::process_group::group_of(shell),
            Some(running.pid),
            "the shell is in a group of its own"
        );

        execs
            .terminate(CommandExecTerminateParams {
                process_id: "t3".into(),
            })
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), running.finish())
            .await
            .expect("it stopped")
            .unwrap();
        // Killed, they are gone once reaped, which a busy machine can take
        // a moment over.
        let alive = |pid| koda_sandbox::process_group::process_alive(pid);
        for _ in 0..250 {
            if ![shell, job, foreground].into_iter().any(alive) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for pid in [shell, job, foreground] {
            // SAFETY: plain integers; don't leave them running.
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        }
        panic!(
            "still running: shell {} job {} foreground {}",
            alive(shell),
            alive(job),
            alive(foreground)
        );
    }

    /// Once `start` returns, its id names the process: a write the client
    /// sends right after the request finds it (it failed on a busy Linux
    /// runner when the start ran in the background).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_started_process_takes_typing_at_once() {
        let execs = Arc::new(CommandExecs::default());
        let (send, seen) = collect();
        let mut p = params(&["sh", "-c", "read line; echo got:$line"]);
        p.process_id = Some("t2".into());
        p.tty = true;
        p.disable_timeout = true;
        let running = execs.start(p, send).unwrap();
        execs
            .write(CommandExecWriteParams {
                process_id: "t2".into(),
                delta_base64: Some(base64::engine::general_purpose::STANDARD.encode("now\n")),
                close_stdin: false,
            })
            .unwrap()
            .answer()
            .await
            .unwrap();
        let answer = tokio::time::timeout(Duration::from_secs(5), running.finish())
            .await
            .expect("it exited")
            .unwrap();
        assert_eq!(answer.exit_code, 0);
        assert!(output(&seen).contains("got:now"), "{:?}", output(&seen));
    }

    /// Typing sent in quick succession arrives in the order sent: each
    /// write joins the process's queue before the next is taken.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn typing_arrives_in_the_order_sent() {
        let execs = Arc::new(CommandExecs::default());
        let (send, seen) = collect();
        let mut p = params(&["sh", "-c", "read line; echo got:$line"]);
        p.process_id = Some("t3".into());
        p.tty = true;
        p.disable_timeout = true;
        let running = execs.start(p, send).unwrap();
        let typed: String = (0..200)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect();
        let queued: Vec<Queued> = typed
            .chars()
            .map(String::from)
            .chain(["\n".to_string()])
            .map(|key| {
                execs
                    .write(CommandExecWriteParams {
                        process_id: "t3".into(),
                        delta_base64: Some(base64::engine::general_purpose::STANDARD.encode(key)),
                        close_stdin: false,
                    })
                    .unwrap()
            })
            .collect();
        // The answers are awaited all at once, as a client sends keys
        // without waiting for each one's answer.
        for result in futures_util::future::join_all(queued.into_iter().map(Queued::answer)).await {
            result.unwrap();
        }
        let answer = tokio::time::timeout(Duration::from_secs(5), running.finish())
            .await
            .expect("it exited")
            .unwrap();
        assert_eq!(answer.exit_code, 0);
        assert!(
            output(&seen).contains(&format!("got:{typed}")),
            "{:?}",
            output(&seen)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn streaming_needs_a_process_id_and_one_id_runs_once() {
        let execs = Arc::new(CommandExecs::default());
        let (send, _) = collect();
        let mut p = params(&["true"]);
        p.tty = true;
        assert!(execs.exec(p, Arc::clone(&send)).await.is_err());
        assert!(execs.exec(params(&[]), send).await.is_err());
    }
}
