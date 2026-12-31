//! `koda serve` on a Unix socket: several clients at once, each hearing its
//! own threads; threads that outlive their client; one server per socket,
//! private to the user. The JSON-RPC itself is `koda serve --stdio`'s,
//! checked in `serve.rs`.
#![cfg(unix)]

use std::collections::VecDeque;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use koda_core::config::{KodaConfig, ProviderType};
use koda_server::socket::{Ended, Options, ServeError, serve_with_config};
use koda_server::stdio::ServeArgs;
use koda_state::db::Database;
use koda_state::db::jobs::{JobSchedule, JobStatus, NewJob};
use koda_state::db::projects::NewProject;
use koda_state::thread_store::{ThreadOrigin, ThreadStore as _};
use koda_test_utils::StuckWrites;
use koda_test_utils::network::{ClaudeReply, FakeLlmServer, ResponseTemplate};
use koda_test_utils::openai::{chat_requests, model, text, tool_call, usage};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream, UnixStream};
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;

const WAIT: Duration = Duration::from_secs(30);

/// A command that writes `path` and asks to run outside the sandbox: one
/// Auto asks about.
fn write_file(id: &str, path: &str) -> ResponseTemplate {
    tool_call(
        id,
        "Bash",
        json!({"command": format!("printf hi > {path}"), "outside_sandbox": true, "reason": "test"}),
    )
}

fn config(server: &FakeLlmServer) -> KodaConfig {
    config_at(server.url())
}

/// [`config`] for a model at `url`.
fn config_at(url: String) -> KodaConfig {
    let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
    config.base_url = url;
    config.model = "stub".to_string();
    config.model_settings.model = "stub".to_string();
    config.max_context_tokens = 100_000;
    config.model_settings.max_context_tokens = 100_000;
    config
}

/// A model whose first reply streams `before`, then holds its stream open
/// until [`PausedModel::release`], then streams `after`: a reply caught
/// part-way, which `FakeLlmServer` can't do, as it sends a body whole.
/// Every later request is answered "(no more replies)".
struct PausedModel {
    url: String,
    release: Arc<Notify>,
    _serving: JoinHandle<()>,
}

impl PausedModel {
    async fn start(before: &[&str], after: &[&str]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let release = Arc::new(Notify::new());
        let replies = Arc::new(AtomicUsize::new(0));
        let owned =
            |pieces: &[&str]| -> Vec<String> { pieces.iter().map(|p| p.to_string()).collect() };
        let (before, after) = (owned(before), owned(after));
        let serving = {
            let release = Arc::clone(&release);
            tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        return;
                    };
                    let (release, replies) = (Arc::clone(&release), Arc::clone(&replies));
                    let (before, after) = (before.clone(), after.clone());
                    tokio::spawn(async move {
                        let _ = answer_one(stream, &release, &replies, &before, &after).await;
                    });
                }
            })
        };
        Self {
            url,
            release,
            _serving: serving,
        }
    }

    /// Let the first reply stream the rest.
    fn release(&self) {
        self.release.notify_one();
    }
}

/// Answer one HTTP request on `stream`, then close it: a chat request with
/// a streamed reply ([`PausedModel`]), anything else with a 404.
async fn answer_one(
    mut stream: TcpStream,
    release: &Notify,
    replies: &AtomicUsize,
    before: &[String],
    after: &[String],
) -> std::io::Result<()> {
    let mut reader = BufReader::new(&mut stream);
    let mut head = String::new();
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
        if line == "\r\n" {
            break;
        }
        if head.is_empty() {
            head = line;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    if !(head.starts_with("POST ") && head.contains("/chat/completions")) {
        return stream
            .write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            .await;
    }
    stream
        .write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
              transfer-encoding: chunked\r\nconnection: close\r\n\r\n",
        )
        .await?;
    async fn event(stream: &mut TcpStream, data: Value) -> std::io::Result<()> {
        let event = format!("data: {data}\n\n");
        let chunk = format!("{:x}\r\n{event}\r\n", event.len());
        stream.write_all(chunk.as_bytes()).await?;
        stream.flush().await
    }
    let piece = |p: &String| json!({"choices": [{"delta": {"content": p}}]});
    if replies.fetch_add(1, Ordering::SeqCst) == 0 {
        for p in before {
            event(&mut stream, piece(p)).await?;
        }
        release.notified().await;
        for p in after {
            event(&mut stream, piece(p)).await?;
        }
    } else {
        event(&mut stream, piece(&"(no more replies)".to_string())).await?;
    }
    event(
        &mut stream,
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    )
    .await?;
    event(&mut stream, usage(200, 20)).await?;
    let done = "data: [DONE]\n\n";
    let chunk = format!("{:x}\r\n{done}\r\n0\r\n\r\n", done.len());
    stream.write_all(chunk.as_bytes()).await
}

/// The text a thread's message `item` was streamed in `lines`.
fn streamed(lines: &[Value], item: &str) -> String {
    lines
        .iter()
        .filter(|l| l["method"] == "item/agentMessage/delta" && l["params"]["itemId"] == item)
        .map(|l| l["params"]["delta"].as_str().unwrap())
        .collect()
}

/// A running `koda serve` on a socket in a temp folder.
struct Server {
    socket: PathBuf,
    stop: Option<oneshot::Sender<()>>,
    served: JoinHandle<Result<Ended, ServeError>>,
    _dir: Option<tempfile::TempDir>,
}

impl Server {
    async fn start(config: KodaConfig, unload_delay: Duration) -> Self {
        Self::start_waiting(config, unload_delay, Duration::from_secs(60)).await
    }

    /// [`Server::start`], with requests waiting `approval_wait` for an answer.
    async fn start_waiting(
        config: KodaConfig,
        unload_delay: Duration,
        approval_wait: Duration,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut server =
            Self::start_in_waiting(dir.path(), config, unload_delay, approval_wait).await;
        server._dir = Some(dir);
        server
    }

    /// Serve with its state in `dir`, which the caller keeps.
    async fn start_in(dir: &Path, config: KodaConfig, unload_delay: Duration) -> Self {
        Self::start_in_waiting(dir, config, unload_delay, Duration::from_secs(60)).await
    }

    async fn start_in_waiting(
        dir: &Path,
        config: KodaConfig,
        unload_delay: Duration,
        approval_wait: Duration,
    ) -> Self {
        Self::start_in_with(
            dir,
            config,
            Options {
                unload_delay: Some(unload_delay),
                idle_exit: None,
                managed: false,
                approval_wait: Some(approval_wait),
                ..Options::default()
            },
        )
        .await
    }

    /// [`Server::start`] with these options.
    async fn start_with(config: KodaConfig, options: Options) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut server = Self::start_in_with(dir.path(), config, options).await;
        server._dir = Some(dir);
        server
    }

    async fn start_in_with(dir: &Path, config: KodaConfig, options: Options) -> Self {
        let socket = dir.join("serve").join("koda.sock");
        Self::start_at(dir, socket, config, options).await
    }

    /// Serve at `socket` with its state in `dir`.
    async fn start_at(dir: &Path, socket: PathBuf, config: KodaConfig, options: Options) -> Self {
        let (stop, stopped) = oneshot::channel::<()>();
        let served = tokio::spawn(serve_with_config(
            args(dir),
            config,
            socket.clone(),
            options,
            async {
                let _ = stopped.await;
            },
        ));
        let deadline = Instant::now() + WAIT;
        while UnixStream::connect(&socket).await.is_err() {
            assert!(!served.is_finished(), "koda serve stopped before listening");
            assert!(Instant::now() < deadline, "koda serve never listened");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Self {
            socket,
            stop: Some(stop),
            served,
            _dir: None,
        }
    }

    async fn stop(mut self) {
        let _ = self.stop.take().unwrap().send(());
        tokio::time::timeout(WAIT, &mut self.served)
            .await
            .expect("koda serve didn't stop")
            .unwrap()
            .unwrap();
        assert!(!self.socket.exists(), "the socket is removed on stop");
    }
}

fn args(dir: &Path) -> ServeArgs {
    let project = dir.join("project");
    std::fs::create_dir_all(&project).unwrap();
    ServeArgs {
        config_file: koda_server::ConfigFile::in_dir(&dir.join("config")),
        project_root: project,
        home: dir.join("config"),
    }
}

/// One client on the socket.
struct Client {
    input: OwnedWriteHalf,
    output: BufReader<OwnedReadHalf>,
    next_id: i64,
    pending: VecDeque<Value>,
}

impl Client {
    async fn connect(server: &Server) -> Self {
        let stream = UnixStream::connect(&server.socket).await.unwrap();
        let (output, input) = stream.into_split();
        Self {
            input,
            output: BufReader::new(output),
            next_id: 1,
            pending: VecDeque::new(),
        }
    }

    /// Connected and initialized.
    async fn ready(server: &Server) -> Self {
        Self::ready_with(server, json!({})).await
    }

    /// Connected and initialized, saying it takes `capabilities`.
    async fn ready_with(server: &Server, capabilities: Value) -> Self {
        let mut client = Self::connect(server).await;
        let init = client
            .send_request(
                "initialize",
                json!({
                    "clientInfo": {"name": "socket-test", "version": "0"},
                    "capabilities": capabilities,
                }),
            )
            .await;
        client.response(init).await.unwrap();
        client
    }

    async fn send_request(&mut self, method: &str, params: Value) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.input
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        id
    }

    /// The next line, those set aside first; `None` once the socket closes.
    async fn read(&mut self) -> Option<Value> {
        if let Some(line) = self.pending.pop_front() {
            return Some(line);
        }
        self.socket_line().await
    }

    /// The next line from the socket itself.
    async fn socket_line(&mut self) -> Option<Value> {
        let mut line = String::new();
        let read = tokio::time::timeout(WAIT, self.output.read_line(&mut line))
            .await
            .expect("koda serve wrote nothing in time")
            .unwrap();
        (read > 0).then(|| serde_json::from_str(&line).unwrap())
    }

    /// The answer to request `id`; every other line is kept, in the order it
    /// came, for [`Client::seen`]. An answer already set aside is taken from
    /// where it lies, as Codex's test client takes a pending message.
    async fn response(&mut self, id: i64) -> Result<Value, Value> {
        let is_answer = |l: &Value| l["id"] == id && l.get("method").is_none();
        let answer = match self.pending.iter().position(is_answer) {
            Some(at) => self.pending.remove(at).unwrap(),
            None => loop {
                let line = self.socket_line().await.expect("the socket closed");
                if is_answer(&line) {
                    break line;
                }
                self.pending.push_back(line);
            },
        };
        match answer.get("error") {
            Some(error) => Err(error.clone()),
            None => Ok(answer["result"].clone()),
        }
    }

    /// Answer Koda's request `id`.
    async fn answer(&mut self, id: &Value, result: Value) {
        let line = json!({"jsonrpc": "2.0", "id": id, "result": result});
        self.input
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        let id = self.send_request(method, params).await;
        self.response(id).await
    }

    /// Lines up to and including the first `method` message.
    async fn until_method(&mut self, method: &str) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let line = self.read().await.expect("the socket closed");
            let done = line["method"] == method;
            seen.push(line);
            if done {
                return seen;
            }
        }
    }

    /// Lines up to and including the first `pick` matches.
    async fn until(&mut self, pick: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let line = self.read().await.expect("the socket closed");
            let done = pick(&line);
            seen.push(line);
            if done {
                return seen;
            }
        }
    }

    /// The lines set aside so far, taken.
    fn seen(&mut self) -> Vec<Value> {
        self.pending.drain(..).collect()
    }

    async fn start_thread(&mut self) -> String {
        let started = self.request("thread/start", json!({})).await.unwrap();
        started["thread"]["id"].as_str().unwrap().to_string()
    }
}

fn thread_of(line: &Value) -> Option<&str> {
    let params = &line["params"];
    params["threadId"]
        .as_str()
        .or_else(|| params["thread"]["id"].as_str())
}

/// Two clients at once: each is answered and hears its own threads' turns,
/// as Codex routes a thread's messages to its subscribers, and both hear
/// what changes the list of threads.
#[tokio::test(flavor = "multi_thread")]
async fn each_client_hears_its_own_threads() {
    let server = model(vec![text("for alpha")]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut alpha = Client::ready(&koda).await;
    let mut beta = Client::ready(&koda).await;
    let alpha_thread = alpha.start_thread().await;
    let beta_thread = beta.start_thread().await;
    assert_ne!(alpha_thread, beta_thread);

    alpha
        .request(
            "turn/start",
            json!({"threadId": alpha_thread, "input": [{"type": "text", "text": "hi"}]}),
        )
        .await
        .unwrap();
    let heard = alpha.until_method("turn/completed").await;
    assert!(
        heard
            .iter()
            .any(|l| l["method"] == "item/agentMessage/delta"),
        "{heard:?}"
    );
    // What changes the list of threads (a start, a rename, a delete) goes
    // to every client, as Codex sends them; a thread's turns only to its
    // own.
    let lists = |l: &Value| {
        matches!(
            l["method"].as_str(),
            Some(
                "thread/started"
                    | "thread/name/updated"
                    | "thread/deleted"
                    | "thread/status/changed"
                    | "thread/summary/updated"
            )
        )
    };
    assert!(
        heard
            .iter()
            .all(|l| lists(l) || thread_of(l).is_none_or(|s| s == alpha_thread)),
        "{heard:?}"
    );
    assert!(
        heard
            .iter()
            .any(|l| l["method"] == "thread/started" && thread_of(l) == Some(beta_thread.as_str())),
        "alpha hears of beta's new thread: {heard:?}"
    );

    // Beta heard its own thread start, and of alpha's turn nothing.
    beta.request("state/read", json!({})).await.unwrap();
    let beta_heard = beta.seen();
    assert!(
        beta_heard
            .iter()
            .all(|l| lists(l) || thread_of(l) != Some(alpha_thread.as_str())),
        "{beta_heard:?}"
    );
    assert!(
        beta_heard
            .iter()
            .any(|l| l["method"] == "thread/started" && thread_of(l) == Some(beta_thread.as_str())),
        "the new thread's first message reaches its client: {beta_heard:?}"
    );
    koda.stop().await;
}

/// A notification a connection opted out of in `initialize` never reaches
/// it, as Codex's `optOutNotificationMethods`; another connection, and
/// requests and responses, are unaffected.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_opts_out_of_notifications_it_names() {
    let server = model(vec![text("streamed reply"), text("again")]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut quiet = Client::ready_with(
        &koda,
        json!({"optOutNotificationMethods": ["item/agentMessage/delta"]}),
    )
    .await;
    let mut loud = Client::ready(&koda).await;

    let mut heard = Vec::new();
    for client in [&mut quiet, &mut loud] {
        let thread = client.start_thread().await;
        client
            .request(
                "turn/start",
                json!({"threadId": thread, "input": [{"type": "text", "text": "hi"}]}),
            )
            .await
            .unwrap();
        let mut lines = client.seen();
        lines.extend(client.until_method("turn/completed").await);
        heard.push(lines);
    }
    let deltas = |lines: &[Value]| {
        lines
            .iter()
            .filter(|l| l["method"] == "item/agentMessage/delta")
            .count()
    };
    assert_eq!(deltas(&heard[0]), 0, "{:?}", heard[0]);
    assert!(deltas(&heard[1]) > 0, "{:?}", heard[1]);
    // The reply still arrives whole on the item that completes it.
    assert!(
        heard[0]
            .iter()
            .any(|l| l["method"] == "item/completed"
                && l["params"]["item"]["text"] == "streamed reply"),
        "{:?}",
        heard[0]
    );
    koda.stop().await;
}

/// A thread resumed with its goal active goes on with it as soon as the
/// client has the answer, as Codex's `thread/resume` runs its idle step: no
/// other request is needed, and the client hears the goal's turn from its
/// start.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_thread_goes_on_with_its_active_goal() {
    let server = model(vec![
        tool_call("call_1", "UpdateGoal", json!({"status": "complete"})),
        text("Done: the goal is complete."),
    ])
    .await;
    let koda = Server::start(config(&server), Duration::from_millis(300)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    // Set in Plan, where Koda starts no turn on a goal.
    client
        .request(
            "thread/settings/update",
            json!({"threadId": thread, "mode": "plan"}),
        )
        .await
        .unwrap();
    client
        .request(
            "thread/goal/set",
            json!({"threadId": thread, "objective": "Ship it"}),
        )
        .await
        .unwrap();
    client
        .request("thread/unsubscribe", json!({"threadId": thread}))
        .await
        .unwrap();
    client
        .until(|l| {
            l["method"] == "thread/status/changed"
                && thread_of(l) == Some(thread.as_str())
                && l["params"]["status"]["type"] == "notLoaded"
        })
        .await;
    assert!(chat_requests(&server).await.is_empty());

    client
        .request(
            "thread/resume",
            json!({"threadId": thread, "config": {"mode": "auto"}}),
        )
        .await
        .unwrap();
    let lines = client.until_method("turn/completed").await;
    assert!(
        lines.iter().any(|l| l["method"] == "turn/started"),
        "{lines:?}"
    );
    let requests = chat_requests(&server).await;
    assert!(
        requests[0]
            .to_string()
            .contains("Continue working toward the active thread goal"),
        "{}",
        requests[0]
    );
    koda.stop().await;
}

/// A thread outlives the client that opened it: another client attaches
/// to it as it runs, as Codex subscribes a client that resumes a loaded
/// thread. Once it has had no client and no turn for the unload delay it
/// closes, as Codex unloads a thread, and opening it again starts it anew.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_outlives_its_client_until_it_is_idle() {
    let server = model(vec![]).await;
    // The unload delay is the time the second client has to attach after
    // the first leaves; 300 ms wasn't always enough on a busy Linux runner
    // (CI, 2026-11-27).
    let koda = Server::start(config(&server), Duration::from_secs(2)).await;
    let mut first = Client::ready(&koda).await;
    let thread = first.start_thread().await;
    // `thread/started` goes to every client connected when it is sent,
    // which can be after `thread/start` is answered. The first client waits
    // for it, so the second isn't connected yet to hear it and take it for
    // the thread starting again (macOS runner, 2026-11-28).
    first.until_method("thread/started").await;
    // Connected before the first leaves, so only its one request has to
    // reach the server within the unload delay, not a new connection too.
    let mut second = Client::ready(&koda).await;
    drop(first);

    // Still open: attaching gives it as it runs, without starting it again.
    let attached = second
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap();
    assert_eq!(attached["thread"]["id"], thread.as_str());
    assert_eq!(attached["thread"]["model"], "stub", "{attached}");
    assert!(attached["thread"]["tools"].is_array(), "{attached}");
    assert!(
        second
            .seen()
            .iter()
            .all(|l| l["method"] != "thread/started"),
        "attached, not started again"
    );

    // `thread/unsubscribe` leaves it to the idle rule.
    let left = second
        .request("thread/unsubscribe", json!({"threadId": thread}))
        .await
        .unwrap();
    assert_eq!(left["status"], "unsubscribed");
    let again = second
        .request("thread/unsubscribe", json!({"threadId": thread}))
        .await
        .unwrap();
    assert_eq!(again["status"], "notLoaded");

    // Closed once idle past the delay: opening it starts it again. Every
    // client is told when it closes, so wait for that, not for a time.
    second
        .until(|l| {
            l["method"] == "thread/status/changed"
                && thread_of(l) == Some(thread.as_str())
                && l["params"]["status"]["type"] == "notLoaded"
        })
        .await;
    let reopened = second
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap();
    assert_eq!(reopened["thread"]["id"], thread.as_str());
    // Started anew: `thread/started` is said, before or after the answer,
    // as the two travel apart.
    second
        .until(|l| l["method"] == "thread/started" && thread_of(l) == Some(thread.as_str()))
        .await;
    koda.stop().await;
}

/// `thread_unload_delay_secs` in the config file sets how long a thread
/// with no client and nothing running stays open, as Codex's
/// `thread_unload_delay_secs` does: an always-on machine keeps its threads,
/// and their background work, far longer than the default minute.
#[tokio::test(flavor = "multi_thread")]
async fn the_config_file_sets_how_long_an_idle_thread_stays_open() {
    let server = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config").join("config.toml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "thread_unload_delay_secs = 1\n").unwrap();
    let koda = Server::start_in_with(
        dir.path(),
        config(&server),
        Options {
            unload_delay: None,
            idle_exit: None,
            managed: false,
            approval_wait: Some(Duration::from_secs(60)),
            ..Options::default()
        },
    )
    .await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    client.until_method("thread/started").await;
    let left = client
        .request("thread/unsubscribe", json!({"threadId": thread}))
        .await
        .unwrap();
    assert_eq!(left["status"], "unsubscribed");
    // Closed after a second, not the default minute: [`Client::until`]
    // gives up well before that.
    client
        .until(|l| {
            l["method"] == "thread/status/changed"
                && thread_of(l) == Some(thread.as_str())
                && l["params"]["status"]["type"] == "notLoaded"
        })
        .await;
    koda.stop().await;
}

/// A model whose main agent's calls take `main` in order and whose
/// sub-agents' calls take `agent` in order, each then "(no more replies)".
async fn model_with_agent(
    main: Vec<ResponseTemplate>,
    agent: Vec<ResponseTemplate>,
) -> FakeLlmServer {
    use koda_test_utils::network::Request;
    use koda_test_utils::openai::is_sub_agent_request;
    use std::sync::Mutex;
    let server = FakeLlmServer::spawn().await;
    let main = Mutex::new(VecDeque::from(main));
    let agent = Mutex::new(VecDeque::from(agent));
    server
        .mount_fn("POST", r".*/chat/completions$", move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
            let queue = if is_sub_agent_request(&body) {
                &agent
            } else {
                &main
            };
            queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| text("(no more replies)"))
        })
        .await;
    server
}

/// The model's call that starts a background agent given `prompt`.
fn background_agent(prompt: &str) -> ResponseTemplate {
    tool_call(
        "call_agent",
        "InvokeAgent",
        json!({"agent_name": "task", "prompt": prompt, "run_in_background": true}),
    )
}

/// What `thread/list` says thread `id` is doing.
async fn status_of(client: &mut Client, id: &str) -> Value {
    let listed = client.request("thread/list", json!({})).await.unwrap();
    listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == id)
        .map(|s| s["status"].clone())
        .unwrap_or_else(|| panic!("{id} isn't listed: {listed}"))
}

/// A thread whose client has gone stays open while a background agent
/// it started runs, as Codex keeps a thread whose agent is running (its
/// eviction answers `Busy`), and closes once the agent is done and the
/// unload delay has passed after that. Up to 0.8.9's #2035 the thread
/// closed after the delay, which since #2035 stops its background agents:
/// switching threads in the app stopped an agent the user had left
/// running, its finish never told to the model.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_stays_open_while_its_background_agent_runs() {
    const AGENT_THINKS: Duration = Duration::from_secs(3);
    const UNLOAD: Duration = Duration::from_millis(300);
    let server = model_with_agent(
        vec![background_agent("Audit the code."), text("Started.")],
        vec![text("Audit done.").set_delay(AGENT_THINKS)],
    )
    .await;
    let koda = Server::start(config(&server), UNLOAD).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    client
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "audit it"}]}),
        )
        .await
        .unwrap();
    client
        .until(|l| l["method"] == "turn/completed" && thread_of(l) == Some(thread.as_str()))
        .await;
    let left = client
        .request("thread/unsubscribe", json!({"threadId": thread}))
        .await
        .unwrap();
    assert_eq!(left["status"], "unsubscribed");
    let left_at = Instant::now();

    // Well past the unload delay, the agent's model still thinking: open.
    tokio::time::sleep(UNLOAD * 4).await;
    let status = status_of(&mut client, &thread).await;
    assert_ne!(status["type"], "notLoaded", "closed under its agent");

    // Once the agent is done, its finish is told to the model in a turn of
    // the thread's own, and then the thread closes.
    client
        .until(|l| {
            l["method"] == "thread/status/changed"
                && thread_of(l) == Some(thread.as_str())
                && l["params"]["status"]["type"] == "notLoaded"
        })
        .await;
    assert!(
        left_at.elapsed() >= AGENT_THINKS - UNLOAD * 4,
        "closed after {:?}",
        left_at.elapsed()
    );
    let told = chat_requests(&server).await.iter().any(|body| {
        !koda_test_utils::openai::is_sub_agent_request(body)
            && body.to_string().contains("Audit done.")
    });
    assert!(told, "the agent's finish never reached the model");
    koda.stop().await;
}

/// An approval a background agent asks while its thread has no client
/// waits for one, as Codex keeps a thread waiting on an approval loaded: a
/// client that comes back after the unload delay is sent it and answers it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_agent_s_approval_waits_past_the_unload_delay() {
    const UNLOAD: Duration = Duration::from_millis(300);
    let server = model_with_agent(
        vec![background_agent("Write the report."), text("Started.")],
        vec![write_file("w1", "report.txt"), text("Written.")],
    )
    .await;
    let koda = Server::start(config(&server), UNLOAD).await;
    let mut first = Client::ready(&koda).await;
    let thread = first.start_thread().await;
    first
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "report"}]}),
        )
        .await
        .unwrap();
    let asked = first.until_method("item/toolCall/requestApproval").await;
    let request_id = asked.last().unwrap()["id"].clone();
    drop(first);

    tokio::time::sleep(UNLOAD * 4).await;
    let mut second = Client::ready(&koda).await;
    second
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap();
    let resent = second.until_method("item/toolCall/requestApproval").await;
    assert_eq!(resent.last().unwrap()["id"], request_id);
    assert!(
        resent.iter().all(|l| l["method"] != "thread/started"),
        "the thread closed and was started again"
    );
    second
        .answer(&request_id, json!({"decision": "accept"}))
        .await;
    let project = koda
        .socket
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("project");
    let deadline = Instant::now() + WAIT;
    while !project.join("report.txt").exists() {
        assert!(
            Instant::now() < deadline,
            "the agent never wrote its report"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    koda.stop().await;
}

// ── Background work told as it changes ────────────────────────────────

/// Whether `line` is thread `thread`'s `thread/backgroundTerminals/changed`.
fn background_changed(line: &Value, thread: &str) -> bool {
    line["method"] == "thread/backgroundTerminals/changed" && thread_of(line) == Some(thread)
}

/// The agents a `changed` lists (absent when none).
fn listed_agents(line: &Value) -> Vec<Value> {
    line["params"]["agents"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// A client hears a background agent start while the turn that started it
/// still runs, and hears it end, `agentEnded` first, then the `changed`
/// without it, as Claude Code sends `task_notification` before the
/// `background_tasks_changed` that drops the task; nobody asks for the
/// list. Before, a client had to list again after its own events, and an
/// agent's end reached it only as text at the parent's next step.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_hears_its_background_agent_start_and_end() {
    let server = model_with_agent(
        vec![background_agent("Audit the code."), text("Started.")],
        vec![text("Audit done.")],
    )
    .await;
    // Holds the turn's second call (its arguments name the task) and the
    // agent's own, until the test has seen the agent listed.
    let gate = server.gate("Audit the code.").await;
    let koda = Server::start(config_at(gate.url()), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    client
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "audit it"}]}),
        )
        .await
        .unwrap();
    let started = client
        .until(|l| background_changed(l, &thread) && !listed_agents(l).is_empty())
        .await;
    assert!(
        started.iter().all(|l| l["method"] != "turn/completed"),
        "the agent was told only after the turn: {started:?}"
    );
    let agent = listed_agents(started.last().unwrap()).remove(0);
    assert_eq!(agent["agentName"], "task");
    assert_eq!(agent["prompt"], "Audit the code.");
    assert!(agent["mode"].is_string(), "no mode: {agent}");
    assert_eq!(started.last().unwrap()["params"]["waiting"], true);

    gate.release();
    let ended = client
        .until(|l| background_changed(l, &thread) && listed_agents(l).is_empty())
        .await;
    let ending = ended
        .iter()
        .find(|l| l["method"] == "thread/backgroundTerminals/agentEnded")
        .unwrap_or_else(|| panic!("no agentEnded before the agent left the list: {ended:?}"));
    assert_eq!(ending["params"]["threadId"], thread);
    assert_eq!(ending["params"]["agentId"], agent["agentId"]);
    assert_eq!(ending["params"]["agentName"], "task");
    assert_eq!(ending["params"]["status"], "completed");
    assert_eq!(ending["params"]["agentThreadId"], agent["threadId"]);
    koda.stop().await;
}

/// An agent whose run ends with an error ends `failed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_agent_that_fails_ends_failed() {
    let server = model_with_agent(
        vec![background_agent("Audit the code."), text("Started.")],
        vec![
            ResponseTemplate::new(400)
                .set_body_json(json!({"error": {"message": "the agent's request is malformed"}})),
        ],
    )
    .await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    client
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "audit it"}]}),
        )
        .await
        .unwrap();
    let seen = client
        .until(|l| {
            l["method"] == "thread/backgroundTerminals/agentEnded"
                && thread_of(l) == Some(thread.as_str())
        })
        .await;
    assert_eq!(seen.last().unwrap()["params"]["status"], "failed");
    koda.stop().await;
}

/// A second client that joins the thread while its agent runs is sent
/// the list right after its answer, as Claude Code sends its live set to a
/// host that initializes again: it learns what runs without waiting for
/// the next change.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_joins_is_sent_what_runs() {
    let server = model_with_agent(
        vec![background_agent("Audit the code."), text("Started.")],
        vec![text("Audit done.")],
    )
    .await;
    let gate = server.gate("Audit the code.").await;
    let koda = Server::start(config_at(gate.url()), Duration::from_secs(60)).await;
    let mut first = Client::ready(&koda).await;
    let thread = first.start_thread().await;
    first
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "audit it"}]}),
        )
        .await
        .unwrap();
    let listed = first
        .until(|l| background_changed(l, &thread) && !listed_agents(l).is_empty())
        .await;
    let agent = listed_agents(listed.last().unwrap()).remove(0);

    let mut second = Client::ready(&koda).await;
    let joined = second
        .send_request("thread/resume", json!({"threadId": thread}))
        .await;
    second.response(joined).await.unwrap();
    let snapshot = second.until(|l| background_changed(l, &thread)).await;
    assert_eq!(
        listed_agents(snapshot.last().unwrap())[0]["agentId"],
        agent["agentId"],
        "the joiner wasn't told what runs"
    );
    gate.release();
    koda.stop().await;
}

/// A client that leaves while a sub-agent works and comes back is sent
/// what runs; reading the sub-agent's thread gives its turn so far, the
/// call still waiting on an approval included, as reading an open thread
/// does; and the rest comes live, nothing twice. Codex's TUI backfills a
/// child thread the same way, with `thread/read`. Before, the read had
/// only what the store had, without the open call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_comes_back_reads_a_running_agent_s_turn_so_far() {
    let server = model_with_agent(
        vec![background_agent("Write the report."), text("Started.")],
        vec![write_file("w1", "report.txt"), text("Written.")],
    )
    .await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut first = Client::ready(&koda).await;
    let thread = first.start_thread().await;
    first
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "report"}]}),
        )
        .await
        .unwrap();
    // Its clients have heard it waits on the approval.
    first
        .until(|l| {
            background_changed(l, &thread)
                && listed_agents(l)
                    .first()
                    .is_some_and(|a| a["waitingForApproval"] == true)
        })
        .await;
    drop(first);

    let mut second = Client::ready(&koda).await;
    second
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap();
    let snapshot = second.until(|l| background_changed(l, &thread)).await;
    let agent = listed_agents(snapshot.last().unwrap()).remove(0);
    let child = agent["threadId"]
        .as_str()
        .expect("the agent has a thread")
        .to_string();
    assert_eq!(agent["waitingForApproval"], true);
    let asked = second.until_method("item/toolCall/requestApproval").await;
    let request_id = asked.last().unwrap()["id"].clone();

    let read = second
        .request(
            "thread/read",
            json!({"threadId": child, "includeTurns": true}),
        )
        .await
        .unwrap();
    let turn = read["thread"]["turns"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(turn["status"], "inProgress", "{turn}");
    let items = turn["items"].as_array().unwrap();
    let kinds: Vec<&str> = items.iter().filter_map(|i| i["type"].as_str()).collect();
    assert_eq!(items[0]["type"], "userMessage", "{kinds:?}");
    let call = items
        .iter()
        .find(|i| i["id"] == "w1")
        .unwrap_or_else(|| panic!("the open call isn't in the read: {kinds:?}"));
    let read_ids: Vec<Value> = items.iter().map(|i| i["id"].clone()).collect();

    second
        .answer(&request_id, json!({"decision": "accept"}))
        .await;
    let rest = second
        .until(|l| background_changed(l, &thread) && listed_agents(l).is_empty())
        .await;
    let of_child = |method: &str| -> Vec<Value> {
        rest.iter()
            .filter(|l| l["method"] == method && thread_of(l) == Some(child.as_str()))
            .map(|l| l["params"]["item"].clone())
            .collect()
    };
    let started = of_child("item/started");
    let completed = of_child("item/completed");
    assert!(
        started.iter().all(|item| !read_ids.contains(&item["id"])),
        "an item the read had started again: {started:?}"
    );
    let finished: Vec<&Value> = completed.iter().filter(|i| i["id"] == call["id"]).collect();
    assert_eq!(
        finished.len(),
        1,
        "the call completed {} times",
        finished.len()
    );
    let replies: Vec<&Value> = completed
        .iter()
        .filter(|i| i["type"] == "agentMessage")
        .collect();
    assert_eq!(replies.len(), 1, "{completed:?}");
    assert_eq!(replies[0]["text"], "Written.");
    koda.stop().await;
}

/// `thread/resume` of a sub-agent's thread while the thread that runs
/// it is open is refused: it would open a second engine on the same
/// history, and its messages would go to the parent's clients.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resuming_a_sub_agent_s_thread_its_parent_runs_is_refused() {
    let server = model_with_agent(
        vec![background_agent("Write the report."), text("Started.")],
        vec![write_file("w1", "report.txt"), text("Written.")],
    )
    .await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    client
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "report"}]}),
        )
        .await
        .unwrap();
    let listed = client
        .until(|l| {
            background_changed(l, &thread)
                && listed_agents(l)
                    .first()
                    .is_some_and(|a| a["threadId"].is_string())
        })
        .await;
    let child = listed_agents(listed.last().unwrap())[0]["threadId"]
        .as_str()
        .unwrap()
        .to_string();
    let refused = client
        .request("thread/resume", json!({"threadId": child}))
        .await
        .expect_err("a running sub-agent's thread opened as a thread of its own");
    let message = refused["message"].as_str().unwrap();
    assert!(
        message.contains("sub-agent") && message.contains(&thread),
        "{message}"
    );
    koda.stop().await;
}

/// Each connection sends `initialize` first, once.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_initializes_once_before_anything_else() {
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::connect(&koda).await;
    let early = client.request("state/read", json!({})).await;
    assert!(
        early.is_err_and(|e| e["message"] == "Not initialized"),
        "requests wait for initialize"
    );
    let init = json!({"clientInfo": {"name": "t", "version": "0"}});
    let answer = client.request("initialize", init.clone()).await.unwrap();
    assert_eq!(answer["serverInfo"]["name"], "koda");
    let twice = client.request("initialize", init).await;
    assert!(twice.is_err_and(|e| e["message"] == "Already initialized"));
    // Another connection initializes on its own.
    let mut other = Client::ready(&koda).await;
    other.request("state/read", json!({})).await.unwrap();
    koda.stop().await;
}

/// `fuzzyFileSearch` over the socket: the client's roots, searched by the
/// server, in Codex's shape; nothing outside them.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_searches_its_folder_for_files() {
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/main.rs"), "").unwrap();
    std::fs::write(root.join("README.md"), "").unwrap();
    std::fs::write(dir.path().join("main-outside.rs"), "").unwrap();
    let root = root.display().to_string();
    let mut client = Client::ready(&koda).await;

    let found = client
        .request(
            "fuzzyFileSearch",
            json!({"query": "main", "roots": [root], "cancellationToken": "composer"}),
        )
        .await
        .unwrap();
    assert_eq!(
        found,
        json!({"files": [{
            "root": root,
            "path": "src/main.rs",
            "match_type": "file",
            "file_name": "main.rs",
            "score": found["files"][0]["score"],
            "indices": [4, 5, 6, 7],
        }]})
    );
    let folder = client
        .request("fuzzyFileSearch", json!({"query": "src", "roots": [root]}))
        .await
        .unwrap();
    assert_eq!(folder["files"][0]["path"], "src");
    assert_eq!(folder["files"][0]["match_type"], "directory");
    let empty = client
        .request("fuzzyFileSearch", json!({"query": "", "roots": [root]}))
        .await
        .unwrap();
    assert_eq!(empty, json!({"files": []}));
    let relative = client
        .request(
            "fuzzyFileSearch",
            json!({"query": "main", "roots": ["app"]}),
        )
        .await;
    assert!(relative.is_err(), "a relative root is refused");
    koda.stop().await;
}

/// One server per socket: a second is refused while the first runs, and a
/// socket a crashed server left behind is replaced.
#[tokio::test(flavor = "multi_thread")]
async fn one_server_per_socket_and_a_stale_one_is_replaced() {
    let server = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let second = serve_with_config(
        args(dir.path()),
        config(&server),
        koda.socket.clone(),
        Options::default(),
        std::future::pending(),
    )
    .await;
    assert!(matches!(second, Err(ServeError::InUse(_))), "{second:?}");
    let socket = koda.socket.clone();
    koda.stop().await;

    // A socket file with nobody behind it, as a crash leaves one.
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    assert!(socket.exists());
    let again = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    Client::ready(&again).await;
    again.stop().await;
}

/// Only its owner reaches the socket, in a folder only they can change.
#[tokio::test(flavor = "multi_thread")]
async fn the_socket_is_private_to_its_owner() {
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&koda.socket), 0o600);
    assert_eq!(mode(koda.socket.parent().unwrap()), 0o700);
    koda.stop().await;

    // A folder others may write to is refused.
    let dir = tempfile::tempdir().unwrap();
    let open = dir.path().join("serve");
    std::fs::create_dir(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
    let refused = serve_with_config(
        args(dir.path()),
        config(&server),
        open.join("koda.sock"),
        Options::default(),
        std::future::pending(),
    )
    .await;
    assert!(
        matches!(&refused, Err(ServeError::Socket { error, .. })
            if error.kind() == std::io::ErrorKind::PermissionDenied),
        "{refused:?}"
    );
}

/// An approval left waiting when its client goes is sent to a client that
/// attaches to the thread, as Codex replays a pending request; a second
/// client attached hears that the first answered it.
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_waits_for_a_client_that_attaches() {
    let server = model(vec![write_file("w1", "a.txt"), text("Written.")]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut first = Client::ready(&koda).await;
    let thread = first.start_thread().await;
    first
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "write it"}]}),
        )
        .await
        .unwrap();
    let asked = first.until_method("item/toolCall/requestApproval").await;
    let request_id = asked.last().unwrap()["id"].clone();
    drop(first);

    // Two clients attach; each is sent the waiting approval after the
    // thread.
    let mut second = Client::ready(&koda).await;
    let attached = second
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap();
    assert_eq!(attached["thread"]["id"], thread.as_str());
    let resent = second.until_method("item/toolCall/requestApproval").await;
    assert_eq!(resent.last().unwrap()["id"], request_id);
    let mut third = Client::ready(&koda).await;
    third
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap();
    third.until_method("item/toolCall/requestApproval").await;

    second
        .answer(&request_id, json!({"decision": "accept"}))
        .await;
    let done = second.until_method("turn/completed").await;
    assert_eq!(
        done.last().unwrap()["params"]["turn"]["status"],
        "completed"
    );
    let project = koda
        .socket
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("project");
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "hi"
    );
    // The other client is told it was answered, so it can drop its prompt.
    let heard = third.until_method("serverRequest/resolved").await;
    assert_eq!(heard.last().unwrap()["params"]["requestId"], request_id);
    koda.stop().await;
}

/// A scheduled run with nobody there: the command that would ask is left out
/// and the turn ends. It is still offered once the thread has closed, on a
/// server that started since, and allowed, that very command runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_run_goes_on_and_offers_what_it_left_out() {
    let server = model(vec![
        write_file("w1", "a.txt"),
        text("Left out."),
        write_file("w2", "a.txt"),
        text("Written."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let minute = Duration::from_secs(60);
    let koda = Server::start_in(dir.path(), config(&server), minute).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let job = json!({
        "type": "scheduledJob", "jobId": "j", "name": "Write",
        "text": "Yes, write a.txt", "request": "write a.txt every day",
    });
    let turn = json!({"threadId": thread, "input": [job]});
    client.request("turn/start", turn).await.unwrap();
    let lines = client.until_method("turn/completed").await;
    let asked = |l: &Value| l["method"] == "item/toolCall/requestApproval";
    assert!(!lines.iter().any(asked), "{lines:#?}");
    let ended = &lines.last().unwrap()["params"]["turn"];
    assert_eq!(ended["status"], "completed");
    let requests = chat_requests(&server).await;
    let prompt = requests[0]["messages"].to_string();
    assert!(
        prompt.contains("the scheduled job \\\"Write\\\" is due")
            && prompt.contains("Yes, write a.txt"),
        "{prompt}"
    );
    let written = dir.path().join("project").join("a.txt");
    assert!(!written.exists());
    let request = json!("write a.txt every day");
    assert_eq!(running_request(dir.path(), &thread).await, request);
    koda.stop().await;
    let koda = Server::start_in(dir.path(), config(&server), minute).await;

    let mut client = Client::ready(&koda).await;
    client
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap();
    let offered = client.until_method("thread/heldBack").await;
    let command = &offered.last().unwrap()["params"]["commands"][0];
    assert_eq!(command["command"], "printf hi > a.txt");
    let answer = json!({"threadId": thread, "itemId": command["itemId"], "allow": true});
    client
        .request("thread/heldBack/answer", answer)
        .await
        .unwrap();
    client.until_method("turn/completed").await;
    assert_eq!(std::fs::read_to_string(written).unwrap(), "hi");
    // Still the job's run, until they start a turn of their own.
    assert_eq!(running_request(dir.path(), &thread).await, request);
    say(&mut client, &thread, "thanks").await;
    assert_eq!(running_request(dir.path(), &thread).await, Value::Null);
    koda.stop().await;
}

/// The words that asked for the scheduled job whose run goes on in `thread`, as
/// the second model is shown them; null in a turn of the user's own.
async fn running_request(dir: &Path, thread: &str) -> Value {
    use koda_state::thread_store::ThreadStore;
    let home = dir.join("config");
    let db = koda_state::db::Database::init(&home).await.unwrap();
    let kept = db.get_metadata(thread, "held_back").await.unwrap();
    serde_json::from_str::<Value>(&kept.unwrap()).unwrap()["run"].clone()
}

/// Someone who answers what the run asks is here, whatever it asked: the next
/// command is asked about, not left out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_to_a_scheduled_run_attends_it() {
    let page = json!({"url": "https://made-up.example/x", "prompt": "What is it?"});
    let server = model(vec![
        tool_call("p1", "WebFetch", page),
        write_file("w1", "a.txt"),
        text("Done."),
    ])
    .await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let job = json!([{"type": "scheduledJob", "jobId": "j", "name": "Look", "text": "Look."}]);
    let run = json!({"threadId": thread, "input": job});
    client.request("turn/start", run).await.unwrap();
    for tool in ["WebFetch", "Bash"] {
        let asked = client.until_method("item/toolCall/requestApproval").await;
        let asked = asked.last().unwrap();
        assert_eq!(asked["params"]["tool"], tool, "{asked}");
        let no = json!({"decision": "decline"});
        client.answer(&asked["id"].clone(), no).await;
    }
    client.until_method("turn/completed").await;
    koda.stop().await;
}

/// A question of the run's that nobody answers in time isn't an answer: the run
/// goes on without anyone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scheduled_run_nobody_answered_goes_on_alone() {
    let page = json!({"url": "https://made-up.example/x", "prompt": "What is it?"});
    let server = model(vec![
        tool_call("p1", "WebFetch", page),
        write_file("w1", "a.txt"),
        text("Done."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let (minute, moment) = (Duration::from_secs(60), Duration::from_millis(200));
    let koda = Server::start_in_waiting(dir.path(), config(&server), minute, moment).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let job = json!([{"type": "scheduledJob", "jobId": "j", "name": "Look", "text": "Look."}]);
    let run = json!({"threadId": thread, "input": job});
    client.request("turn/start", run).await.unwrap();
    let lines = client.until_method("turn/completed").await;
    let asked = |l: &&Value| l["method"] == "item/toolCall/requestApproval";
    assert_eq!(lines.iter().filter(asked).count(), 1, "{lines:#?}");
    let held = |l: &Value| l["method"] == "thread/heldBack";
    assert!(lines.iter().any(held), "{lines:#?}");
    koda.stop().await;
}

/// A sub-agent's thread that a client has open goes with its parent: closed, and
/// said to be deleted. It stayed open with nothing behind it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleting_a_thread_closes_its_sub_agents_threads() {
    use koda_state::thread_store::{ThreadOrigin, ThreadStore, source};
    let server = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let db = koda_state::db::Database::init(&dir.path().join("config"))
        .await
        .unwrap();
    let project = dir.path().join("project");
    // Closed: a sub-agent's thread doesn't open by its id beside its parent.
    let own = ThreadOrigin::default();
    let parent = db
        .create_thread_from("default", &project, &own)
        .await
        .unwrap();
    let origin = ThreadOrigin {
        source: Some(source::SUB_AGENT.into()),
        parent_thread_id: Some(parent.clone()),
        ..Default::default()
    };
    let child = db
        .create_thread_from("explore", &project, &origin)
        .await
        .unwrap();
    client
        .request("thread/resume", json!({"threadId": child}))
        .await
        .unwrap();
    client
        .request("thread/delete", json!({"threadId": parent}))
        .await
        .unwrap();
    let mut deleted = Vec::new();
    while deleted.len() < 2 {
        let heard = client.until_method("thread/deleted").await;
        deleted.push(thread_of(heard.last().unwrap()).unwrap().to_string());
    }
    assert_eq!(deleted, [parent, child.clone()]);
    let prompt = json!({"threadId": child, "input": [{"type": "text", "text": "go"}]});
    let refused = client.request("turn/start", prompt).await.unwrap_err();
    assert!(refusal(refused).1.contains("no open thread"));
    koda.stop().await;
}

/// The next turn of an open thread uses the API key set since, and the one after
/// it none once that is removed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_thread_uses_a_new_api_key() {
    let server = model(vec![text("One."), text("Two."), text("Three.")]).await;
    let gate = server.gate("messages").await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    // One no other test uses: a key is the process's.
    let provider = "together";
    let key = |key: &str| json!({"providerId": provider, "apiKey": key});
    client
        .request("modelProvider/apiKey/set", key("first-key"))
        .await
        .unwrap();
    let started = client
        .request(
            "thread/start",
            json!({"modelProvider": provider, "baseUrl": gate.url(), "model": "stub"}),
        )
        .await
        .unwrap();
    let thread = started["thread"]["id"].as_str().unwrap().to_string();
    let prompt = json!({"threadId": thread, "input": [{"type": "text", "text": "go"}]});
    client.request("turn/start", prompt.clone()).await.unwrap();
    // During the turn, and another provider's after it.
    let other = json!({"providerId": "mistral", "apiKey": "other-key"});
    for key in [key("second-key"), other] {
        client
            .request("modelProvider/apiKey/set", key)
            .await
            .unwrap();
    }
    gate.release();
    client.until_method("turn/completed").await;
    client.request("turn/start", prompt.clone()).await.unwrap();
    client.until_method("turn/completed").await;
    client
        .request(
            "modelProvider/apiKey/remove",
            json!({"providerId": provider}),
        )
        .await
        .unwrap();
    client.request("turn/start", prompt).await.unwrap();
    client.until_method("turn/completed").await;
    let sent: Vec<String> = server
        .received_requests()
        .await
        .iter()
        .filter(|r| r.url.path().ends_with("/chat/completions"))
        .map(|r| r.headers.get("authorization"))
        .map(|key| key.map_or("none", |key| key.to_str().unwrap()).to_string())
        .collect();
    assert_eq!(sent, ["Bearer first-key", "Bearer second-key", "none"]);
    koda.stop().await;
}

/// A thread that begins with only a picture is named by the first words after
/// it, and one that begins with a file by that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_that_begins_with_a_picture_gets_a_name() {
    let server = model(vec![text("A cat."), text("Grey."), text("Read.")]).await;
    let dir = tempfile::tempdir().unwrap();
    let koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let picture = json!({"type": "image", "url": format!("data:image/png;base64,{png}")});
    let words = json!({"type": "text", "text": "what is in it?"});
    std::fs::write(dir.path().join("project/notes.md"), "hi\n").unwrap();
    let file = json!({"type": "mention", "name": "notes.md", "path": "notes.md"});
    for (inputs, name) in [
        (vec![picture.clone(), words.clone()], "what is in it?"),
        (vec![file], "notes.md"),
    ] {
        let thread = client.start_thread().await;
        for input in inputs {
            let turn = json!({"threadId": thread, "input": [input]});
            client.request("turn/start", turn).await.unwrap();
            client.until_method("turn/completed").await;
        }
        let read = client
            .request("thread/read", json!({"threadId": thread}))
            .await
            .unwrap();
        assert_eq!(read["thread"]["name"], name, "{read}");
    }

    // Koda's own words to the model aren't the thread's preview, and a name the
    // person gives during the picture's turn stays.
    let gate = server.gate("messages").await;
    let start = json!({"modelProvider": "lm-studio", "baseUrl": gate.url(), "model": "stub"});
    let started = client.request("thread/start", start).await.unwrap();
    let thread = started["thread"]["id"].as_str().unwrap().to_string();
    let mode = json!({"threadId": thread, "mode": "plan"});
    client
        .request("thread/settings/update", mode)
        .await
        .unwrap();
    for (input, name) in [(picture, "My cat"), (words, "")] {
        let turn = json!({"threadId": thread, "input": [input]});
        client.request("turn/start", turn).await.unwrap();
        if !name.is_empty() {
            let named = json!({"threadId": thread, "name": name});
            client.request("thread/name/set", named).await.unwrap();
        }
        gate.release();
        client.until_method("turn/completed").await;
    }
    let read = client
        .request("thread/read", json!({"threadId": thread}))
        .await
        .unwrap();
    assert_eq!(read["thread"]["name"], "My cat", "{read}");
    assert_eq!(read["thread"]["preview"], "what is in it?", "{read}");
    koda.stop().await;
}

/// A scheduled run isn't the user's turn: a goal they stopped stays stopped,
/// and the job's prompt can't be slipped into a turn of theirs. A goal they set
/// next goes by their own words, not by the job's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scheduled_run_leaves_a_stopped_goal_alone() {
    let server = model(vec![]).await;
    let gate = server.gate("Ship it").await;
    let dir = tempfile::tempdir().unwrap();
    let minute = Duration::from_secs(60);
    let koda = Server::start_in(dir.path(), config_at(gate.url()), minute).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let goal = json!({"threadId": thread, "objective": "Ship it"});
    client.request("thread/goal/set", goal).await.unwrap();
    let started = client.until_method("turn/started").await;
    let turn = started.last().unwrap()["params"]["turn"]["id"].clone();
    let job = json!([{
        "type": "scheduledJob", "jobId": "j", "name": "Look", "text": "Look.", "request": "look",
    }]);
    let steer = json!({"threadId": thread, "expectedTurnId": turn, "input": job});
    let refused = client.request("turn/steer", steer).await.unwrap_err();
    assert!(
        refused.to_string().contains("a turn of their own"),
        "{refused}"
    );
    let stop = json!({"threadId": thread, "turnId": turn});
    client.request("turn/interrupt", stop).await.unwrap();
    client.until_method("turn/completed").await;
    gate.release();

    let run = json!({"threadId": thread, "input": job});
    client.request("turn/start", run).await.unwrap();
    client.until_method("turn/completed").await;
    // The goal would go on once the first of these is answered.
    for _ in 0..3 {
        let get = json!({"threadId": thread});
        client.request("thread/goal/get", get).await.unwrap();
    }
    let went_on = client.seen().iter().any(|l| l["method"] == "turn/started");
    assert!(!went_on, "the goal went on by itself");
    assert_eq!(running_request(dir.path(), &thread).await, "look");

    let both = json!([job[0], {"type": "text", "text": "and this"}]);
    let both = json!({"threadId": thread, "input": both});
    let refused = client.request("turn/start", both).await.unwrap_err();
    assert!(refused.to_string().contains("scheduled job"), "{refused}");
    let on = json!({"threadId": thread, "status": "active"});
    client.request("thread/goal/set", on).await.unwrap();
    client.until_method("turn/started").await;
    assert_eq!(running_request(dir.path(), &thread).await, Value::Null);
    koda.stop().await;
}

/// What the server sends to every connection, subscribed or not, as Codex
/// sends a thread's start, rename, delete, archive and status.
fn is_broadcast(line: &Value) -> bool {
    matches!(
        line["method"].as_str(),
        Some(
            "thread/started"
                | "thread/name/updated"
                | "thread/deleted"
                | "thread/archived"
                | "thread/unarchived"
                | "thread/status/changed"
        )
    )
}

/// A client that joins a thread mid-turn is told the turn as it stands,
/// with the tool call still open in it, then the approval it waits on, then
/// everything after, each once, as Codex merges a thread's active turn into
/// `thread/resume`'s answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_joins_mid_turn_gets_the_turn_as_it_stands() {
    let server = model(vec![write_file("w1", "a.txt"), text("Written.")]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut first = Client::ready(&koda).await;
    let thread = first.start_thread().await;
    first
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "write it"}]}),
        )
        .await
        .unwrap();
    let asked = first.until_method("item/toolCall/requestApproval").await;
    let request_id = asked.last().unwrap()["id"].clone();

    // The first client stays: the thread is open and its turn running.
    let mut second = Client::connect(&koda).await;
    let init = second
        .send_request(
            "initialize",
            json!({"clientInfo": {"name": "joiner", "version": "0"}}),
        )
        .await;
    second.response(init).await.unwrap();
    let join = second
        .send_request("thread/resume", json!({"threadId": thread}))
        .await;
    // Nothing of the thread reaches it before the answer but what goes to
    // every client: a thread's start, name, deletion and status. The status
    // change for the waiting approval can race the join, and did on CI.
    let mut before = Vec::new();
    let joined = loop {
        let line = second.read().await.expect("the join is answered");
        if line["id"] == join {
            break line["result"].clone();
        }
        before.push(line);
    };
    assert!(
        before
            .iter()
            .all(|l| thread_of(l) != Some(thread.as_str()) || is_broadcast(l)),
        "{before:?}"
    );

    let turns = joined["thread"]["turns"].as_array().unwrap();
    let turn = turns.last().unwrap();
    assert_eq!(turn["status"], "inProgress", "{turn}");
    let items = turn["items"].as_array().unwrap();
    let kinds: Vec<&str> = items.iter().map(|i| i["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["userMessage", "toolCall"], "{turn}");
    let call = &items[1];
    assert_eq!(call["status"], "inProgress", "{call}");
    assert_eq!(call["id"], "w1");
    assert!(call["completedAtMs"].is_null(), "{call}");
    assert_eq!(joined["thread"]["model"], "stub", "as it runs: {joined}");
    assert_eq!(
        joined["thread"]["status"],
        json!({"type": "active", "activeFlags": ["waitingOnApproval"]}),
        "{joined}"
    );

    // What its turns run with, as `thread/settings/updated` says it.
    let settings = &joined["thread"]["settings"];
    assert_eq!(settings["model"], "stub", "{joined}");
    assert_eq!(settings["mode"], "auto", "{joined}");

    // Then what it wasn't there to hear (the token counts, on this turn),
    // the approval still waiting, and once that is answered, the call's
    // end and the rest of the turn, the call's start not again.
    let resent = second.until_method("item/toolCall/requestApproval").await;
    assert_eq!(resent.last().unwrap()["id"], request_id);
    let usage = resent
        .iter()
        .find(|l| l["method"] == "thread/tokenUsage/updated")
        .expect("the token counts follow the answer");
    assert_eq!(usage["params"]["turnId"], turn["id"], "{usage}");
    assert!(
        usage["params"]["tokenUsage"]["total"]["totalTokens"].as_u64() > Some(0),
        "{usage}"
    );
    first
        .answer(&request_id, json!({"decision": "accept"}))
        .await;
    let rest = second.until_method("turn/completed").await;
    let of_the_call: Vec<&str> = rest
        .iter()
        .filter(|l| l["params"]["item"]["id"] == "w1")
        .map(|l| l["method"].as_str().unwrap())
        .collect();
    assert_eq!(of_the_call, ["item/completed"], "{rest:?}");
    assert!(
        rest.iter()
            .any(|l| l["method"] == "serverRequest/resolved"
                && l["params"]["requestId"] == request_id),
        "{rest:?}"
    );
    koda.stop().await;
}

/// A client that only reads an open thread mid-turn gets the running turn
/// as a joiner would, its open tool call included, from `thread/read` and
/// `thread/turns/list` alike, as Codex's `thread/read` merges a thread's
/// active turn.
#[tokio::test(flavor = "multi_thread")]
async fn reading_a_thread_mid_turn_has_its_open_items() {
    let server = model(vec![write_file("w1", "a.txt"), text("Written.")]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut first = Client::ready(&koda).await;
    let thread = first.start_thread().await;
    first
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "write it"}]}),
        )
        .await
        .unwrap();
    let asked = first.until_method("item/toolCall/requestApproval").await;
    let request_id = asked.last().unwrap()["id"].clone();

    let mut reader = Client::ready(&koda).await;
    let read = reader
        .request(
            "thread/read",
            json!({"threadId": thread, "includeTurns": true}),
        )
        .await
        .unwrap();
    let listed = reader
        .request("thread/turns/list", json!({"threadId": thread}))
        .await
        .unwrap();
    for turn in [
        read["thread"]["turns"].as_array().unwrap().last().unwrap(),
        &listed["data"][0],
    ] {
        assert_eq!(turn["status"], "inProgress", "{turn}");
        let items = turn["items"].as_array().unwrap();
        let kinds: Vec<&str> = items.iter().map(|i| i["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["userMessage", "toolCall"], "{turn}");
        assert_eq!(items[1]["status"], "inProgress", "{turn}");
        assert!(items[1]["completedAtMs"].is_null(), "{turn}");
    }

    first
        .answer(&request_id, json!({"decision": "accept"}))
        .await;
    first.until_method("turn/completed").await;
    let listed = reader
        .request("thread/turns/list", json!({"threadId": thread}))
        .await
        .unwrap();
    let turn = &listed["data"][0];
    assert_eq!(turn["status"], "completed", "{turn}");
    assert_eq!(turn["items"][1]["status"], "completed", "{turn}");
    koda.stop().await;
}

/// Every client hears what a thread is doing as it changes, the ones that
/// never opened it too, and a list says it, as Codex's `thread/status/changed`
/// and `Thread.status` do.
#[tokio::test(flavor = "multi_thread")]
async fn every_client_hears_what_a_thread_is_doing() {
    let server = model(vec![write_file("w1", "a.txt"), text("Written.")]).await;
    let koda = Server::start(config(&server), Duration::from_millis(300)).await;
    let mut owner = Client::ready(&koda).await;
    let mut watcher = Client::ready(&koda).await;
    let thread = owner.start_thread().await;
    let status_of = |listed: &Value| listed["data"][0]["status"].clone();
    let listed = watcher.request("thread/list", json!({})).await.unwrap();
    assert_eq!(status_of(&listed), json!({"type": "idle"}), "{listed}");

    owner
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "write it"}]}),
        )
        .await
        .unwrap();
    let asked = owner.until_method("item/toolCall/requestApproval").await;
    let request_id = asked.last().unwrap()["id"].clone();
    // It reaches the watcher after the request that caused it reached the
    // owner; a list then says the same.
    let waiting = json!({"type": "active", "activeFlags": ["waitingOnApproval"]});
    let mut seen = Vec::new();
    while seen.last() != Some(&waiting) {
        let heard = watcher.until_method("thread/status/changed").await;
        let last = heard.last().unwrap();
        assert_eq!(thread_of(last), Some(thread.as_str()), "{last}");
        seen.push(last["params"]["status"].clone());
    }
    let listed = watcher.request("thread/list", json!({})).await.unwrap();
    assert_eq!(status_of(&listed), waiting, "{listed}");

    owner
        .answer(&request_id, json!({"decision": "accept"}))
        .await;
    owner.until_method("turn/completed").await;
    drop(owner);
    // Answered, the turn runs on and ends; with no client it then closes.
    let gone = json!({"type": "notLoaded"});
    while seen.last() != Some(&gone) {
        let heard = watcher.until_method("thread/status/changed").await;
        seen.push(heard.last().unwrap()["params"]["status"].clone());
    }
    assert_eq!(
        seen,
        [
            json!({"type": "active", "activeFlags": []}),
            waiting,
            json!({"type": "active", "activeFlags": []}),
            json!({"type": "idle"}),
            gone,
        ]
    );
    let listed = watcher.request("thread/list", json!({})).await.unwrap();
    assert_eq!(status_of(&listed), json!({"type": "notLoaded"}), "{listed}");
    koda.stop().await;
}

/// A thread's requests take effect in the order they were sent, as Codex
/// queues a thread's: of several updates sent without waiting, each is said
/// in the order sent, and the last is what the thread ends with.
#[tokio::test(flavor = "multi_thread")]
async fn a_threads_requests_take_effect_in_the_order_sent() {
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let modes = ["plan", "auto", "plan", "auto", "plan", "auto", "plan"];
    let mut sent = Vec::new();
    for mode in modes {
        sent.push(
            client
                .send_request(
                    "thread/settings/update",
                    json!({"threadId": thread, "mode": mode}),
                )
                .await,
        );
    }
    for id in sent {
        client.response(id).await.unwrap();
    }
    // An answer and a notification travel apart, as in Codex: wait for the
    // notifications themselves, as Codex's tests read each
    // `thread/settings/updated`, not for a later answer.
    let mut heard = client.seen();
    let updates = |heard: &[Value]| {
        heard
            .iter()
            .filter(|l| l["method"] == "thread/settings/updated")
            .count()
    };
    while updates(&heard) < modes.len() {
        heard.extend(client.until_method("thread/settings/updated").await);
    }
    let said: Vec<String> = heard
        .iter()
        .filter(|l| l["method"] == "thread/settings/updated")
        .map(|l| {
            l["params"]["threadSettings"]["mode"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(said, modes, "each said in the order sent");
    koda.stop().await;
}

/// Changing the mode with `turn/start` is a change of settings like any
/// other: the thread's clients hear it.
#[tokio::test(flavor = "multi_thread")]
async fn a_mode_change_on_turn_start_is_said() {
    let server = model(vec![text("ok")]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    client
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "hi"}], "mode": "plan"}),
        )
        .await
        .unwrap();
    let heard = client.until_method("turn/completed").await;
    let updated = heard
        .iter()
        .find(|l| l["method"] == "thread/settings/updated")
        .expect("the new mode is said");
    assert_eq!(
        updated["params"]["threadSettings"]["mode"], "plan",
        "{updated}"
    );
    koda.stop().await;
}

/// An approval no client answers is refused once the wait runs out, and
/// the turn goes on without it.
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_nobody_answers_is_refused_after_the_wait() {
    let server = model(vec![write_file("w1", "a.txt"), text("Not written.")]).await;
    let koda = Server::start_waiting(
        config(&server),
        Duration::from_secs(60),
        Duration::from_millis(500),
    )
    .await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    client
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "write it"}]}),
        )
        .await
        .unwrap();
    client.until_method("item/toolCall/requestApproval").await;
    // Nobody answers.
    let done = client.until_method("turn/completed").await;
    assert_eq!(
        done.last().unwrap()["params"]["turn"]["status"],
        "completed"
    );
    let project = koda
        .socket
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("project");
    assert!(!project.join("a.txt").exists(), "the write was refused");
    assert!(
        done.iter().any(|l| l["method"] == "serverRequest/resolved"),
        "{done:?}"
    );
    koda.stop().await;
}

/// A reply that reads `path`.
fn read_file(id: &str, path: &str) -> ResponseTemplate {
    let args = json!({"file_path": path});
    let chunks = [
        json!({"choices": [{"delta": {"tool_calls": [{
            "index": 0,
            "id": id,
            "type": "function",
            "function": {"name": "Read", "arguments": args.to_string()},
        }]}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 100, "completion_tokens": 10}}),
    ];
    let mut body: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    body.push_str("data: [DONE]\n\n");
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body)
}

/// An open thread says where its folder's repository stands, as Codex's
/// `Thread.gitInfo`: to the client that opened it and to one that attaches
/// to it later. A folder outside a repository has none.
#[tokio::test(flavor = "multi_thread")]
async fn an_open_thread_says_which_branch_it_is_on() {
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let folders = tempfile::tempdir().unwrap();
    let (repo, plain) = (folders.path().join("repo"), folders.path().join("plain"));
    for folder in [&repo, &plain] {
        std::fs::create_dir(folder).unwrap();
    }
    let git = |args: &[&str]| {
        let done = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(done.status.success(), "git {args:?}: {done:?}");
    };
    git(&["init", "-q", "-b", "feature"]);
    git(&["commit", "-q", "--allow-empty", "-m", "first"]);
    let (repo, plain) = (repo.canonicalize().unwrap(), plain.canonicalize().unwrap());

    let mut client = Client::ready(&koda).await;
    let started = client
        .request("thread/start", json!({"cwd": repo.display().to_string()}))
        .await
        .unwrap();
    let git_info = &started["thread"]["gitInfo"];
    assert_eq!(git_info["branch"], "feature", "{started}");
    assert_eq!(
        git_info["sha"].as_str().map(str::len),
        Some(40),
        "{started}"
    );
    assert!(git_info.get("originUrl").is_none(), "no origin: {started}");
    let thread = started["thread"]["id"].as_str().unwrap().to_string();
    client.until_method("thread/started").await;

    // A second client attaching to it, as the app does to a TUI's thread.
    let mut second = Client::ready(&koda).await;
    let attached = second
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap();
    assert_eq!(attached["thread"]["gitInfo"], *git_info, "{attached}");

    let outside = client
        .request("thread/start", json!({"cwd": plain.display().to_string()}))
        .await
        .unwrap();
    assert!(outside["thread"].get("gitInfo").is_none(), "{outside}");
}

/// `gitDiffToRemote` gives everything the working tree changed, a new file
/// a command wrote included, and refuses a folder outside a repository.
#[tokio::test(flavor = "multi_thread")]
async fn the_working_tree_diff_has_what_any_command_changed() {
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let folders = tempfile::tempdir().unwrap();
    let (repo, plain) = (folders.path().join("repo"), folders.path().join("plain"));
    for folder in [&repo, &plain] {
        std::fs::create_dir(folder).unwrap();
    }
    let git = |args: &[&str]| {
        let done = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(done.status.success(), "git {args:?}: {done:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-q", "-m", "first"]);
    // What a Bash command might leave: an edit and a new file.
    std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::write(repo.join("made.txt"), "by a command\n").unwrap();

    let mut client = Client::ready(&koda).await;
    let diff = client
        .request(
            "gitDiffToRemote",
            json!({"cwd": repo.canonicalize().unwrap().display().to_string()}),
        )
        .await
        .unwrap();
    let text = diff["diff"].as_str().unwrap();
    assert!(text.contains("a/a.txt") && text.contains("+two"), "{diff}");
    assert!(
        text.contains("b/made.txt") && text.contains("+by a command"),
        "{diff}"
    );
    assert_eq!(diff["sha"].as_str().map(str::len), Some(40), "{diff}");
    // No remote: against HEAD, and no remote branch named.
    assert!(diff.get("baseRef").is_none(), "{diff}");
    assert!(diff.get("untrackedLeftOut").is_none(), "{diff}");

    let outside = client
        .request(
            "gitDiffToRemote",
            json!({"cwd": plain.canonicalize().unwrap().display().to_string()}),
        )
        .await
        .unwrap_err();
    assert!(
        outside["message"]
            .as_str()
            .unwrap_or_default()
            .contains("isn't in a git repository"),
        "{outside}"
    );
    let relative = client
        .request("gitDiffToRemote", json!({"cwd": "repo"}))
        .await
        .unwrap_err();
    assert!(
        relative["message"]
            .as_str()
            .unwrap_or_default()
            .contains("absolute"),
        "{relative}"
    );
}

/// One server for every project: `thread/start` takes the thread's
/// folder (`cwd`) and its own config values (`config`), as Codex's
/// `thread/start` does, and `thread/fork` takes them for the copy.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_works_in_its_own_folder_with_its_own_config() {
    let server = model(vec![read_file("r1", "notes.txt"), text("Read it.")]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let folders = tempfile::tempdir().unwrap();
    let (alpha, beta) = (folders.path().join("alpha"), folders.path().join("beta"));
    for (folder, text) in [(&alpha, "from alpha"), (&beta, "from beta")] {
        std::fs::create_dir(folder).unwrap();
        std::fs::write(folder.join("notes.txt"), text).unwrap();
    }
    let alpha = alpha.canonicalize().unwrap();
    let beta = beta.canonicalize().unwrap();

    let mut client = Client::ready(&koda).await;
    let started = client
        .request(
            "thread/start",
            json!({"cwd": beta.display().to_string(), "config": {"mode": "plan"}}),
        )
        .await
        .unwrap();
    assert_eq!(started["thread"]["cwd"], beta.display().to_string());
    assert_eq!(started["thread"]["mode"], "plan", "its own config");
    let thread = started["thread"]["id"].as_str().unwrap().to_string();
    client
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "read the notes"}]}),
        )
        .await
        .unwrap();
    let heard = client.until_method("turn/completed").await;
    let read = heard
        .iter()
        .find(|l| l["method"] == "item/completed" && l["params"]["item"]["id"] == "r1")
        .unwrap_or_else(|| panic!("no Read: {heard:?}"));
    assert!(read.to_string().contains("from beta"), "{read}");

    // A fork opens where it's told, and belongs there.
    let forked = client
        .request(
            "thread/fork",
            json!({"threadId": thread, "cwd": alpha.display().to_string()}),
        )
        .await
        .unwrap();
    assert_eq!(forked["thread"]["cwd"], alpha.display().to_string());

    // A folder that isn't one, and config Koda doesn't take, are refused.
    for (params, says) in [
        (json!({"cwd": "relative/path"}), "absolute"),
        (
            json!({"cwd": "/no/such/folder/anywhere"}),
            "/no/such/folder",
        ),
        (json!({"config": {"no_such_key": 1}}), "no_such_key"),
        (
            json!({"config": {"model_providers.lmstudio.request_max_retries": 0}}),
            "lm-studio",
        ),
        (json!({"config": {"mode": null}}), "mode"),
    ] {
        let refused = client.request("thread/start", params.clone()).await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|e| e.to_string().contains(says)),
            "{params}: {refused:?}"
        );
    }
    koda.stop().await;
}

/// The client end: [`koda_server::socket::connect`] gives what a host in
/// the process gives, so a client runs a turn over the socket, answers an
/// approval, and hangs up leaving the thread on the server.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_runs_a_turn_over_the_socket() {
    use koda_server::events::Outgoing;
    use koda_server::protocol::{ServerNotification, ServerRequest, methods};
    let server = model(vec![write_file("w1", "a.txt"), text("Written.")]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut connected = koda_server::socket::connect(&koda.socket).await.unwrap();
    let handle = connected.requests.clone();
    let info = handle
        .request::<methods::Initialize>(koda_server::protocol::initialize::InitializeParams {
            client_info: koda_server::protocol::initialize::ClientInfo {
                name: "socket-client".into(),
                version: "0".into(),
                title: None,
            },
            capabilities: None,
        })
        .await
        .unwrap();
    assert_eq!(info.server_info.name, "koda");
    let started = handle
        .request::<methods::ThreadStart>(Default::default())
        .await
        .unwrap();
    let thread = started.thread.id.clone();
    handle
        .request::<methods::TurnStart>(koda_server::protocol::turn::TurnStartParams {
            thread_id: thread.clone(),
            input: vec![koda_server::protocol::turn::UserInput::text("write it")],
            client_user_message_id: None,
            mode: None,
            output_schema: None,
        })
        .await
        .unwrap();
    let mut completed = None;
    while completed.is_none() {
        let event = tokio::time::timeout(WAIT, connected.events.recv())
            .await
            .expect("no event in time")
            .expect("the connection closed");
        match event {
            Outgoing::Request(request @ ServerRequest::ToolCallApproval { .. }) => {
                handle
                    .respond(request.id().clone(), Ok(json!({"decision": "accept"})))
                    .await
                    .unwrap();
            }
            Outgoing::Notification(ServerNotification::TurnCompleted(done)) => {
                completed = Some(done.turn);
            }
            _ => {}
        }
    }
    assert_eq!(
        completed.unwrap().status,
        koda_server::protocol::turn::TurnStatus::Completed
    );
    let project = koda
        .socket
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("project");
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "hi"
    );

    // Hanging up leaves the thread on the server: another client attaches.
    handle.shutdown(connected.host).await;
    let mut other = Client::ready(&koda).await;
    let attached = other
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap();
    assert_eq!(attached["thread"]["id"], thread.as_str());
    koda.stop().await;
}

/// `serve/stop` stops the server, as `claude daemon stop` does; with
/// `ifIdle` only when nothing would be lost, which a TUI of another version
/// asks before it starts its own server.
#[tokio::test(flavor = "multi_thread")]
async fn serve_stop_stops_the_server_unless_asked_only_when_idle() {
    let server = model(vec![]).await;
    let mut koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut asking = Client::ready(&koda).await;
    let mut other = Client::ready(&koda).await;
    let thread = other.start_thread().await;

    let busy = asking
        .request("serve/stop", json!({"ifIdle": true}))
        .await
        .unwrap();
    assert_eq!(busy["stopped"], false, "{busy}");
    assert!(
        busy["reason"].as_str().unwrap().contains(&thread),
        "a thread with a client is in use: {busy}"
    );
    // Its client gone, the thread stays open but idle: stored, so losing
    // nothing. Another client still counts, from its `initialize` answer.
    let mut third = Client::ready(&koda).await;
    drop(other);
    // Asked only if idle, the server says no and changes nothing, so asking
    // again is a wait: here until it has seen the thread's client leave.
    let deadline = Instant::now() + WAIT;
    loop {
        let still = asking
            .request("serve/stop", json!({"ifIdle": true}))
            .await
            .unwrap();
        assert_eq!(still["stopped"], false, "{still}");
        if still["reason"].as_str().unwrap().contains("other client") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the thread is still held: {still}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    drop(third.request("state/read", json!({})).await);
    drop(third);
    // And here until it has seen the last other client leave.
    let deadline = Instant::now() + WAIT;
    loop {
        let idle = asking
            .request("serve/stop", json!({"ifIdle": true}))
            .await
            .unwrap();
        if idle["stopped"] == true {
            break;
        }
        assert!(Instant::now() < deadline, "still held: {idle}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::timeout(WAIT, &mut koda.served)
        .await
        .expect("koda serve didn't stop")
        .unwrap()
        .unwrap();
    assert!(!koda.socket.exists());
}

/// A newer Koda replaces a server whose clients are only connected: none
/// of them can go on with a server of another version, so they don't hold
/// it back, and each is told before it goes.
#[tokio::test(flavor = "multi_thread")]
async fn a_newer_koda_replaces_a_server_whose_clients_are_idle() {
    let server = model(vec![]).await;
    let mut koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut other = Client::ready(&koda).await;
    other.start_thread().await;
    let mut newer = Client::ready(&koda).await;

    let answer = newer
        .request("serve/stop", json!({"ifIdle": true, "forUpdate": "9.9.9"}))
        .await
        .unwrap();
    assert_eq!(answer, json!({"stopped": true}), "{answer}");
    let told = other.until_method("serve/updating").await;
    assert_eq!(
        told.last().unwrap()["params"],
        json!({"version": "9.9.9", "working": 0})
    );
    tokio::time::timeout(WAIT, &mut koda.served)
        .await
        .expect("koda serve didn't stop")
        .unwrap()
        .unwrap();
    assert!(!koda.socket.exists());
}

/// A server that something outside Koda keeps running says, as it makes way
/// for a newer Koda, that it comes back by itself, and ends so that it is
/// started again. A plain stop is for good, also while it waits to make
/// way.
#[tokio::test(flavor = "multi_thread")]
async fn a_managed_server_comes_back_after_an_update_and_not_after_a_stop() {
    let update = json!({"forUpdate": "9.9.9"});
    let update_after_turns = json!({"forUpdate": "9.9.9", "afterTurns": true});
    let stop = json!({});
    for (asks, answer, ended) in [
        (
            vec![&update],
            json!({"stopped": true, "restarts": true}),
            Ended::ForUpdate,
        ),
        (vec![&stop], json!({"stopped": true}), Ended::Stopped),
        (
            vec![&update_after_turns, &stop],
            json!({"stopped": true}),
            Ended::Stopped,
        ),
    ] {
        let server = model(vec![write_file("w1", "a.txt")]).await;
        let mut koda = Server::start_with(
            config(&server),
            Options {
                managed: true,
                ..Options::default()
            },
        )
        .await;
        let mut client = Client::ready(&koda).await;
        let (last, before) = asks.split_last().unwrap();
        if !before.is_empty() {
            // A turn that waits for an approval nobody gives: working.
            let thread = client.start_thread().await;
            client
                .request(
                    "turn/start",
                    json!({"threadId": thread, "input": [{"type": "text", "text": "write it"}]}),
                )
                .await
                .unwrap();
            client.until_method("item/toolCall/requestApproval").await;
        }
        for ask in before {
            let waits = client.request("serve/stop", (*ask).clone()).await.unwrap();
            assert_eq!(waits["draining"], true, "{waits}");
            assert_eq!(waits["restarts"], true, "{waits}");
        }
        let said = client.request("serve/stop", (*last).clone()).await.unwrap();
        assert_eq!(said, answer, "{asks:?}");
        let how = tokio::time::timeout(WAIT, &mut koda.served)
            .await
            .expect("koda serve didn't stop")
            .unwrap()
            .unwrap();
        assert_eq!(how, ended, "{asks:?}");
    }
}

/// A running turn holds it back: asked only if idle, the server says how
/// many threads are working and changes nothing; asked to wait, it
/// refuses new turns with Codex's draining error, tells every client, and
/// stops once the turn ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_newer_koda_waits_for_running_turns_when_asked() {
    let server = model(vec![write_file("w1", "a.txt"), text("Written.")]).await;
    let mut koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut other = Client::ready(&koda).await;
    let thread = other.start_thread().await;
    other
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "write it"}]}),
        )
        .await
        .unwrap();
    let asked = other.until_method("item/toolCall/requestApproval").await;
    let request_id = asked.last().unwrap()["id"].clone();

    let mut newer = Client::ready(&koda).await;
    let busy = newer
        .request("serve/stop", json!({"ifIdle": true, "forUpdate": "9.9.9"}))
        .await
        .unwrap();
    assert_eq!(busy["stopped"], false, "{busy}");
    assert_eq!(busy["working"], 1, "{busy}");
    assert!(busy.get("draining").is_none(), "{busy}");
    // Nothing changed: new turns still start elsewhere.
    let second = other.start_thread().await;
    other
        .request(
            "thread/settings/update",
            json!({"threadId": second, "mode": "plan"}),
        )
        .await
        .unwrap();

    let draining = newer
        .request(
            "serve/stop",
            json!({"forUpdate": "9.9.9", "afterTurns": true}),
        )
        .await
        .unwrap();
    assert_eq!(draining["stopped"], false, "{draining}");
    assert_eq!(draining["draining"], true, "{draining}");
    let told = other.until_method("serve/updating").await;
    assert_eq!(
        told.last().unwrap()["params"],
        json!({"version": "9.9.9", "working": 1})
    );
    let refused = other
        .request(
            "turn/start",
            json!({"threadId": second, "input": [{"type": "text", "text": "anything"}]}),
        )
        .await
        .unwrap_err();
    assert_eq!(refused["data"]["reason"], "serverShuttingDown", "{refused}");
    assert_eq!(
        refused["message"],
        "Server is draining; retry after reconnecting"
    );
    // A goal can be paused, which starts nothing, and not set.
    let goal = |set: Value| {
        let mut params = json!({"threadId": second});
        params
            .as_object_mut()
            .unwrap()
            .extend(set.as_object().unwrap().clone());
        params
    };
    for (set, refused) in [
        (json!({"objective": "Fix it"}), true),
        (json!({"status": "active"}), true),
        (json!({"status": "paused"}), false),
    ] {
        let answer = other.request("thread/goal/set", goal(set.clone())).await;
        let draining = answer.is_err_and(|e| e["data"]["reason"] == "serverShuttingDown");
        assert_eq!(draining, refused, "{set}");
    }
    // Another newer client finds it already waiting.
    let mut another = Client::ready(&koda).await;
    let again = another
        .request("serve/stop", json!({"ifIdle": true, "forUpdate": "9.9.9"}))
        .await
        .unwrap();
    assert_eq!(again["draining"], true, "{again}");
    assert!(!koda.served.is_finished(), "it waits for the turn");

    other
        .answer(&request_id, json!({"decision": "accept"}))
        .await;
    let rest = other.until_method("turn/completed").await;
    assert_eq!(
        rest.last().unwrap()["params"]["turn"]["status"],
        "completed"
    );
    tokio::time::timeout(WAIT, &mut koda.served)
        .await
        .expect("koda serve didn't stop after the turn")
        .unwrap()
        .unwrap();
    assert!(!koda.socket.exists());
}

/// How the built-in `task` agent's system prompt begins: what tells its
/// calls to the model from the main agent's, for a gate that holds them.
const TASK_AGENT: &str = "You are a task worker";

/// A thread of `client`'s whose turn has started a background agent
/// (`task`), once the agent's first call has reached the model at `server`.
async fn with_background_agent(client: &mut Client, server: &FakeLlmServer) -> String {
    let thread = client.start_thread().await;
    client
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "audit it"}]}),
        )
        .await
        .unwrap();
    client
        .until(|l| l["method"] == "turn/completed" && thread_of(l) == Some(thread.as_str()))
        .await;
    let deadline = Instant::now() + WAIT;
    while !chat_requests(server)
        .await
        .iter()
        .any(koda_test_utils::openai::is_sub_agent_request)
    {
        assert!(
            Instant::now() < deadline,
            "the agent never called its model"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    thread
}

/// A background agent running holds the server back for a newer Koda as a
/// running turn does, as Claude Code's supervisor leaves a working thread
/// alone when it moves threads to an update: asked only if idle, the
/// server counts its thread as working; asked to wait, it waits for the
/// agent, whose finish is told to the model before the server goes. Up to
/// #2040 an agent counted for nothing here, and making way cut it off.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_newer_koda_waits_for_a_background_agent() {
    let server = model_with_agent(
        vec![background_agent("Audit the code."), text("Started.")],
        vec![text("Audit done.")],
    )
    .await;
    let gate = server.gate(TASK_AGENT).await;
    let mut koda = Server::start(config_at(gate.url()), Duration::from_secs(60)).await;
    let mut other = Client::ready(&koda).await;
    with_background_agent(&mut other, &server).await;

    let mut newer = Client::ready(&koda).await;
    let busy = newer
        .request("serve/stop", json!({"ifIdle": true, "forUpdate": "9.9.9"}))
        .await
        .unwrap();
    assert_eq!(busy["stopped"], false, "{busy}");
    assert_eq!(busy["working"], 1, "{busy}");
    let draining = newer
        .request(
            "serve/stop",
            json!({"forUpdate": "9.9.9", "afterTurns": true}),
        )
        .await
        .unwrap();
    assert_eq!(draining["draining"], true, "{draining}");
    let told = other.until_method("serve/updating").await;
    assert_eq!(
        told.last().unwrap()["params"],
        json!({"version": "9.9.9", "working": 1})
    );

    gate.release();
    tokio::time::timeout(WAIT, &mut koda.served)
        .await
        .expect("koda serve didn't stop after the agent")
        .unwrap()
        .unwrap();
    let told = chat_requests(&server).await.iter().any(|body| {
        !koda_test_utils::openai::is_sub_agent_request(body)
            && body.to_string().contains("Audit done.")
    });
    assert!(told, "the server went before the agent's finish was told");
}

/// A goal under the evaluator isn't judged while a background agent runs,
/// as Claude Code waits for background work: the agent's finish starts a
/// turn, and that one is judged.
#[tokio::test(flavor = "multi_thread")]
async fn a_goal_is_judged_only_once_its_background_agent_is_done() {
    let server = model_with_agent(
        vec![
            background_agent("Audit the code."),
            text("Started."),
            text("The audit is in."),
            text(r#"{"ok": true, "reason": "audited"}"#),
        ],
        vec![text("Audit done.")],
    )
    .await;
    let gate = server.gate(TASK_AGENT).await;
    let mut config = config_at(gate.url());
    config.goal_judge = koda_config::GoalJudge::Evaluator;
    let koda = Server::start(config, Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    client
        .request(
            "thread/goal/set",
            json!({"threadId": thread, "objective": "Audit the code"}),
        )
        .await
        .unwrap();
    client.until_method("turn/completed").await;
    gate.release();
    let done = client
        .until(|l| {
            l["method"] == "thread/goal/updated" && l["params"]["goal"]["status"] != "active"
        })
        .await;
    let goal = &done.last().unwrap()["params"]["goal"];
    assert_eq!(goal["status"], "complete", "{goal}");
    let judged: Vec<usize> = chat_requests(&server)
        .await
        .iter()
        .filter(|body| !koda_test_utils::openai::is_sub_agent_request(body))
        .enumerate()
        .filter(|(_, body)| body.to_string().contains("only judge whether the goal"))
        .map(|(n, _)| n)
        .collect();
    assert_eq!(judged, [3], "judged while the agent ran");
    let told = chat_requests(&server)
        .await
        .iter()
        .any(|body| body.to_string().contains("The user stopped"));
    assert!(!told, "nobody stopped the agent");
    koda.stop().await;
}

/// A goal held by a background agent alone gets check-ins, as one held by a
/// command does; and once the user stops the agent, which nothing tells the
/// model, the goal goes on and says so, as Claude Code goes on when
/// background work stops without reporting. The agent is stopped from the
/// background list, or in its own thread, as its row in the TUI does.
#[tokio::test(flavor = "multi_thread")]
async fn a_goal_held_by_an_agent_gets_a_check_in_and_goes_on_once_it_is_stopped() {
    tokio::join!(
        a_goals_agent_is_stopped(|thread, agent| {
            let id = &agent["agentId"];
            let params = json!({"threadId": thread, "processId": id});
            ("thread/backgroundTerminals/terminate", params)
        }),
        a_goals_agent_is_stopped(|_, agent| {
            let params = json!({"threadId": agent["threadId"], "turnId": ""});
            ("turn/interrupt", params)
        }),
    );
}

/// The scenario above, the agent stopped with the request `stop` gives for
/// the thread and the agent as listed.
async fn a_goals_agent_is_stopped(stop: impl Fn(&str, &Value) -> (&'static str, Value)) {
    let server = model_with_agent(
        vec![
            background_agent("Audit the code."),
            text("Started."),
            text("Still waiting."),
            text("Still waiting."),
            text("Still waiting."),
            text("Going on without it."),
            text(r#"{"ok": true, "reason": "done"}"#),
        ],
        vec![text("Never read.")],
    )
    .await;
    // Never released: the agent runs until it is stopped.
    let gate = server.gate(TASK_AGENT).await;
    let mut config = config_at(gate.url());
    config.goal_judge = koda_config::GoalJudge::Evaluator;
    config.goal_checkin = Some(Duration::from_millis(200));
    let koda = Server::start(config, Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    client
        .request(
            "thread/goal/set",
            json!({"threadId": thread, "objective": "Audit the code"}),
        )
        .await
        .unwrap();
    // The goal's turn, then the three check-ins there are at most.
    for _ in 0..4 {
        client.until_method("turn/completed").await;
    }
    let checkin = chat_requests(&server).await.iter().any(|body| {
        let sent = body.to_string();
        sent.contains("Check-in: background work") && sent.contains("(task, running for")
    });
    assert!(checkin, "no check-in lists the agent");

    let listed = client
        .request(
            "thread/backgroundTerminals/list",
            json!({"threadId": thread}),
        )
        .await
        .unwrap();
    let (method, params) = stop(&thread, &listed["agents"][0]);
    client.request(method, params).await.unwrap();
    client
        .until(|l| {
            l["method"] == "thread/goal/updated" && l["params"]["goal"]["status"] == "complete"
        })
        .await;
    let told = chat_requests(&server)
        .await
        .iter()
        .filter(|body| {
            let messages = body["messages"].as_array().unwrap();
            let last = messages.last().unwrap().to_string();
            last.contains("The user stopped background work you had started:\\n- agent ")
                && last.contains("Continue working toward")
        })
        .count();
    assert_eq!(told, 1, "the goal's next turn says its agent is gone");
    koda.stop().await;
}

/// What the user stops while the goal is paused is told once it is resumed;
/// what they stop with no goal to wait for it isn't told to the next goal
/// they set.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_is_told_to_the_goal_that_waited_and_no_other() {
    let sleep = |id: &str| {
        tool_call(
            id,
            "Bash",
            json!({"command": "sleep 600", "background": true}),
        )
    };
    let complete = |id: &str| tool_call(id, "UpdateGoal", json!({"status": "complete"}));
    let server = model(vec![
        sleep("a"),
        text("Waiting."),
        // The goal resumed.
        complete("b"),
        text("Done."),
        // A turn of the user's, with no goal to reach.
        sleep("c"),
        text("Started."),
        // Another goal.
        complete("d"),
        text("Done."),
    ])
    .await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let set = |params: Value| {
        let mut params = params;
        params["threadId"] = json!(thread);
        ("thread/goal/set", params)
    };
    let clean = || {
        (
            "thread/backgroundTerminals/clean",
            json!({"threadId": thread}),
        )
    };
    let (method, params) = set(json!({"objective": "Run it"}));
    client.request(method, params).await.unwrap();
    client.until_method("turn/completed").await;
    for (method, params) in [
        set(json!({"status": "paused"})),
        clean(),
        set(json!({"status": "active"})),
    ] {
        client.request(method, params).await.unwrap();
    }
    client.until_method("turn/completed").await;

    let input = json!([{"type": "text", "text": "start it again"}]);
    let turn = json!({"threadId": thread, "input": input});
    client.request("turn/start", turn).await.unwrap();
    client.until_method("turn/completed").await;
    // As `/goal` sets one after a goal that was reached.
    let other = set(json!({"objective": "Something else", "status": "active"}));
    for (method, params) in [clean(), other] {
        client.request(method, params).await.unwrap();
    }
    client.until_method("turn/completed").await;

    let requests = chat_requests(&server).await;
    let last = |n: usize| {
        let messages = requests[n]["messages"].as_array().unwrap();
        messages.last().unwrap().to_string()
    };
    assert!(
        last(2).contains("The user stopped background work you had started:\\n- `sleep 600` (PID "),
        "{}",
        last(2)
    );
    assert!(
        last(6).contains("Continue working toward") && !last(6).contains("The user stopped"),
        "{}",
        last(6)
    );
    koda.stop().await;
}

/// Write `text` as the config file of a server whose state is in `dir`.
fn write_config_file(dir: &Path, text: &str) {
    let file = dir.join("config").join("config.toml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, text).unwrap();
}

/// A server whose config file says `shutdown_grace_secs = grace`, asked to
/// make way for a newer Koda waiting for its work while a background agent
/// runs on that never finishes: how long it took to stop, from the ask.
async fn stopped_for_an_update_after(grace: u64) -> Duration {
    let server = model_with_agent(
        vec![background_agent("Audit the code."), text("Started.")],
        vec![text("Never read.")],
    )
    .await;
    // Never released: the agent runs on.
    let gate = server.gate(TASK_AGENT).await;
    let dir = tempfile::tempdir().unwrap();
    write_config_file(dir.path(), &format!("shutdown_grace_secs = {grace}\n"));
    let mut koda =
        Server::start_in(dir.path(), config_at(gate.url()), Duration::from_secs(60)).await;
    let mut other = Client::ready(&koda).await;
    with_background_agent(&mut other, &server).await;

    let mut newer = Client::ready(&koda).await;
    let asked = Instant::now();
    let draining = newer
        .request(
            "serve/stop",
            json!({"forUpdate": "9.9.9", "afterTurns": true}),
        )
        .await
        .unwrap();
    assert_eq!(draining["draining"], true, "{draining}");
    assert_eq!(draining["working"], 1, "{draining}");
    tokio::time::timeout(WAIT, &mut koda.served)
        .await
        .expect("koda serve waited past the grace")
        .unwrap()
        .unwrap();
    let took = asked.elapsed();
    drop(gate);
    took
}

/// Background work holds a server making way only for the grace Codex's
/// daemon gives its turns, which `shutdown_grace_secs` sets as Codex's
/// `shutdownGraceSeconds` does: an agent that runs on past it is cut off,
/// and the server goes after the second asked for, not the default minute
/// ([`WAIT`] gives up well before that).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_newer_koda_waits_for_background_work_only_so_long() {
    let took = stopped_for_an_update_after(1).await;
    assert!(took >= Duration::from_secs(1), "stopped after {took:?}");
}

/// `shutdown_grace_secs = 0` lets background work hold nothing, as Codex's
/// zero forces the shutdown right after asking for a graceful one: with no
/// turn running, the server goes at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_grace_makes_way_at_once() {
    let took = stopped_for_an_update_after(0).await;
    assert!(took < Duration::from_secs(1), "stopped after {took:?}");
}

/// A grace past Codex's five minutes stops `koda serve` from starting, as
/// Codex's daemon refuses the setting, rather than holding an update back
/// longer than asked for or quietly taking another value.
#[tokio::test(flavor = "multi_thread")]
async fn a_grace_past_five_minutes_stops_koda_serve_starting() {
    let server = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    write_config_file(dir.path(), "shutdown_grace_secs = 301\n");
    let served = serve_with_config(
        args(dir.path()),
        config(&server),
        dir.path().join("serve").join("koda.sock"),
        Options::default(),
        std::future::pending(),
    );
    let error = tokio::time::timeout(WAIT, served)
        .await
        .expect("koda serve started")
        .unwrap_err();
    assert!(matches!(error, ServeError::Config(_)), "{error}");
    assert_eq!(
        error.to_string(),
        "shutdown_grace_secs = 301 is out of range: it must be between 0 and 300 seconds"
    );
}

/// Codex's words to a turn its daemon's restart cut off, which an agent
/// carried over to the new server is told.
const CONTINUATION: &str = "The server restarted and interrupted the previous turn.";

/// A server on `dir`'s store, whose thread started a background command
/// and a background agent, made way for a newer Koda at once: both were
/// cut off. The agent's first call reached `server` and was never
/// answered. The gate it was held at is returned released: the thread
/// keeps its model's address, which the next server's calls go to.
async fn cut_off_by_an_update(
    dir: &Path,
    server: &FakeLlmServer,
) -> koda_test_utils::network::ReplyGate {
    let gate = server.gate(TASK_AGENT).await;
    let mut koda = Server::start_in(dir, config_at(gate.url()), Duration::from_secs(60)).await;
    let mut other = Client::ready(&koda).await;
    with_background_agent(&mut other, server).await;
    let mut newer = Client::ready(&koda).await;
    let answer = newer
        .request("serve/stop", json!({"forUpdate": "9.9.9"}))
        .await
        .unwrap();
    assert_eq!(answer["stopped"], true, "{answer}");
    tokio::time::timeout(WAIT, &mut koda.served)
        .await
        .expect("koda serve didn't stop")
        .unwrap()
        .unwrap();
    gate.release();
    gate
}

/// The model's replies for [`cut_off_by_an_update`]: a background command,
/// then a background agent.
async fn model_for_a_cut_off_agent(agent: Vec<ResponseTemplate>) -> FakeLlmServer {
    model_with_agent(
        vec![
            tool_call(
                "call_sleep",
                "Bash",
                json!({"command": "sleep 600", "background": true}),
            ),
            background_agent("Audit the code."),
            text("Started."),
        ],
        agent,
    )
    .await
}

/// The first request of the main agent's (not a sub-agent's) whose
/// messages contain `needle`, once one has reached `server`.
async fn main_request_with(server: &FakeLlmServer, needle: &str) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(found) = chat_requests(server).await.into_iter().find(|body| {
            !koda_test_utils::openai::is_sub_agent_request(body)
                && body["messages"].to_string().contains(needle)
        }) {
            return found;
        }
        assert!(
            Instant::now() < deadline,
            "no request of the main agent's has {needle:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A background agent cut off by an update goes on in the new server, as
/// Claude Code carries background agents over to a thread's next process
/// and Codex's daemon continues a turn its restart interrupted: the new
/// server opens its thread as it starts, with no client, and the agent
/// continues its own conversation told Codex's words; its finish is told
/// to the model as any background agent's, along with the background
/// command that the update stopped. Up to #2040 the agent was simply gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_agent_cut_off_by_an_update_goes_on_in_the_new_server() {
    let dir = tempfile::tempdir().unwrap();
    let server = model_for_a_cut_off_agent(vec![text("Never read."), text("Audit done.")]).await;
    let _gate = cut_off_by_an_update(dir.path(), &server).await;

    let koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let told = main_request_with(&server, "Audit done.").await;
    let told = told["messages"].to_string();
    assert!(told.contains("background_command_stopped"), "{told}");
    assert!(told.contains("sleep 600"), "{told}");
    let continued: Vec<String> = chat_requests(&server)
        .await
        .iter()
        .filter(|body| koda_test_utils::openai::is_sub_agent_request(body))
        .map(|body| body["messages"].to_string())
        .filter(|messages| messages.contains(CONTINUATION))
        .collect();
    assert_eq!(continued.len(), 1, "{continued:?}");
    assert!(
        continued[0].contains("Audit the code."),
        "not its own conversation: {}",
        continued[0]
    );
    koda.stop().await;
}

/// The server opens the thread of an agent an update cut off before it takes
/// clients. Where the thread waits, for an MCP server it requires here or a
/// model server that doesn't answer, that ends after a while and only the
/// thread waits on: in 0.9.14 no window could connect.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clients_are_served_while_an_interrupted_thread_is_still_opening() {
    let dir = tempfile::tempdir().unwrap();
    let server = model_for_a_cut_off_agent(vec![text("Never read.")]).await;
    let _gate = cut_off_by_an_update(dir.path(), &server).await;
    std::fs::write(
        dir.path().join("config/config.toml"),
        "[mcp_servers.silent]\ncommand = \"sh\"\nargs = [\"-c\", \"cat >/dev/null\"]\nrequired = true\n\
         startup_timeout_sec = 120\n",
    )
    .unwrap();

    let koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let mut client = tokio::time::timeout(WAIT, Client::ready(&koda))
        .await
        .expect("no client was served");
    let listed = client.request("thread/list", json!({})).await.unwrap();
    let thread = listed["data"][0]["id"].as_str().unwrap().to_string();
    let refused = client
        .request("thread/resume", json!({"threadId": thread}))
        .await;
    let said = refused.expect_err("resumed beside the server's own resume");
    assert!(said.to_string().contains("Try again in a moment"), "{said}");
    // And it can be stopped meanwhile.
    koda.stop().await;
}

/// An agent that ran in another mode than its thread opens in now isn't
/// continued, as Codex's recovery won't run an interrupted turn under a
/// changed permission profile; the model is told instead, as of a finished
/// agent. Here the thread's stored mode changed to Plan meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_agent_whose_mode_changed_is_not_continued() {
    let dir = tempfile::tempdir().unwrap();
    let server = model_for_a_cut_off_agent(vec![text("Never read.")]).await;
    let _gate = cut_off_by_an_update(dir.path(), &server).await;

    {
        use koda_state::thread_store::ThreadStore;
        let db = koda_state::db::Database::init(&dir.path().join("config"))
            .await
            .unwrap();
        let threads = db.list_threads(10, &dir.path().join("project")).await;
        let threads = threads.unwrap();
        let mut main = threads.iter().filter(|s| s.parent_thread_id.is_none());
        let thread = main.next().unwrap();
        db.set_thread_mode(&thread.id, "plan").await.unwrap();
    }
    let koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let told = main_request_with(&server, "wasn't continued").await;
    let told = told["messages"].to_string();
    assert!(told.contains("it ran in auto mode"), "{told}");
    assert!(
        !chat_requests(&server)
            .await
            .iter()
            .any(|body| body["messages"].to_string().contains(CONTINUATION)),
        "the agent was continued"
    );
    koda.stop().await;
}

/// Told to stop now, the server stops the running turn: stored, it reads
/// as interrupted when the thread is opened again.
#[tokio::test(flavor = "multi_thread")]
async fn a_newer_koda_can_stop_running_turns() {
    let dir = tempfile::tempdir().unwrap();
    let server = model(vec![write_file("w1", "a.txt"), text("Written.")]).await;
    let mut koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let mut other = Client::ready(&koda).await;
    let thread = other.start_thread().await;
    other
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "write it"}]}),
        )
        .await
        .unwrap();
    other.until_method("item/toolCall/requestApproval").await;

    let mut newer = Client::ready(&koda).await;
    let answer = newer
        .request("serve/stop", json!({"forUpdate": "9.9.9"}))
        .await
        .unwrap();
    assert_eq!(answer["stopped"], true, "{answer}");
    assert_eq!(answer["working"], 1, "{answer}");
    let told = other.until_method("serve/updating").await;
    assert_eq!(told.last().unwrap()["params"]["working"], 0);
    tokio::time::timeout(WAIT, &mut koda.served)
        .await
        .expect("koda serve didn't stop")
        .unwrap()
        .unwrap();

    let koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let mut reader = Client::ready(&koda).await;
    let read = reader
        .request(
            "thread/read",
            json!({"threadId": thread, "includeTurns": true}),
        )
        .await
        .unwrap();
    assert_eq!(
        read["thread"]["turns"][0]["status"], "interrupted",
        "{read}"
    );
    koda.stop().await;
}

/// A client that hangs up while its `thread/start` is being answered
/// doesn't stay the thread's subscriber: another client opens the thread,
/// and once that one leaves it is idle, so the server may stop.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_leaves_while_opening_a_thread_doesnt_keep_it() {
    let server = model(vec![]).await;
    let mut koda = Server::start(config(&server), Duration::from_millis(300)).await;
    // Hears what every client hears: when the thread opens and closes.
    let mut watcher = Client::ready(&koda).await;
    let mut first = Client::ready(&koda).await;
    let thread = first.start_thread().await;
    let closed = |l: &Value| {
        l["method"] == "thread/status/changed"
            && thread_of(l) == Some(thread.as_str())
            && l["params"]["status"]["type"] == "notLoaded"
    };
    drop(first);
    watcher.until(closed).await;

    // It opens the stored thread and hangs up before the answer. The
    // thread opens with nobody, and closes by the idle rule.
    let mut leaver = Client::ready(&koda).await;
    leaver
        .send_request("thread/resume", json!({"threadId": thread}))
        .await;
    drop(leaver);
    watcher
        .until(|l| l["method"] == "thread/started" && thread_of(l) == Some(thread.as_str()))
        .await;
    watcher.until(closed).await;

    let mut next = Client::ready(&koda).await;
    let opened = next
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap_or_else(|e| panic!("the thread can't be opened again: {e}"));
    assert_eq!(opened["thread"]["id"], thread.as_str());
    drop(next);

    // Asked only if idle, it says no while something holds it and changes
    // nothing, so asking again is a wait.
    let deadline = Instant::now() + WAIT;
    loop {
        let idle = watcher
            .request("serve/stop", json!({"ifIdle": true}))
            .await
            .unwrap();
        if idle["stopped"] == true {
            break;
        }
        assert!(Instant::now() < deadline, "still held: {idle}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::timeout(WAIT, &mut koda.served)
        .await
        .expect("koda serve didn't stop")
        .unwrap()
        .unwrap();
}

/// A thread records who started it, by the name its connection gave, and
/// a fork what it was forked from and that it isn't one to keep.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_records_the_client_that_started_it() {
    use koda_state::thread_store::ThreadStore;
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let fork = client
        .request(
            "thread/fork",
            json!({"threadId": thread, "ephemeral": true}),
        )
        .await
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let home = koda._dir.as_ref().unwrap().path().join("config");
    let db = koda_state::db::Database::init(&home).await.unwrap();
    let started = db.get_thread(&thread).await.unwrap().unwrap();
    assert_eq!(started.source.as_deref(), Some("appServer"));
    assert_eq!(started.originator.as_deref(), Some("socket-test"));
    assert!(!started.ephemeral);
    let forked = db.get_thread(&fork).await.unwrap().unwrap();
    assert_eq!(forked.forked_from_id.as_deref(), Some(thread.as_str()));
    assert_eq!(forked.originator.as_deref(), Some("socket-test"));
    assert!(forked.ephemeral);
    koda.stop().await;
}

/// A client that lists threads hears of a rename and a delete another
/// client makes, of a thread it never opened.
#[tokio::test(flavor = "multi_thread")]
async fn every_client_hears_a_rename_and_a_delete() {
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut owner = Client::ready(&koda).await;
    let mut watcher = Client::ready(&koda).await;
    let thread = owner.start_thread().await;

    owner
        .request(
            "thread/name/set",
            json!({"threadId": thread, "name": "renamed"}),
        )
        .await
        .unwrap();
    let renamed = watcher.until_method("thread/name/updated").await;
    let last = renamed.last().unwrap();
    assert_eq!(thread_of(last), Some(thread.as_str()), "{last}");

    owner
        .request("thread/delete", json!({"threadId": thread}))
        .await
        .unwrap();
    let deleted = watcher.until_method("thread/deleted").await;
    assert_eq!(thread_of(deleted.last().unwrap()), Some(thread.as_str()));
    koda.stop().await;
}

/// Threads start in a project, are listed by it, move between projects and
/// outlive one, and every client hears of each change. A fork is in its
/// source's project.
#[tokio::test(flavor = "multi_thread")]
async fn threads_belong_to_projects() {
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let mut watcher = Client::ready(&koda).await;
    let folder = koda._dir.as_ref().unwrap().path().join("project");
    let folder = folder.canonicalize().unwrap();

    let new = json!({
        "name": "  Weather\napp ",
        "roots": [{"path": folder}],
        "metadata": {"icon": "cloud"},
    });
    let made = client.request("project/create", new).await.unwrap()["project"].clone();
    assert_eq!(made["name"], "Weather app");
    assert_eq!(made["roots"], json!([{"path": folder}]));
    let project = made["id"].as_str().unwrap();
    let told = watcher.until_method("project/changed").await;
    assert_eq!(
        told.last().unwrap()["params"],
        json!({"projectId": project, "changeType": "created"})
    );

    let params = json!({"projectId": project});
    let started = client.request("thread/start", params.clone()).await;
    let started = started.unwrap()["thread"].clone();
    assert_eq!(started["projectId"], project);
    let inside = started["id"].as_str().unwrap().to_string();
    let outside = client.start_thread().await;
    assert_eq!(listed_ids(&mut client, params.clone()).await, [&*inside]);
    let in_none = json!({"projectId": null});
    assert_eq!(listed_ids(&mut client, in_none.clone()).await, [&*outside]);
    assert_eq!(listed_ids(&mut client, json!({})).await.len(), 2);
    let forked = client
        .request("thread/fork", json!({"threadId": inside}))
        .await;
    assert_eq!(forked.unwrap()["thread"]["projectId"], project);

    // Moved in, and out again with an empty id.
    for (to, now) in [(project, json!(project)), ("", Value::Null)] {
        let moved = client
            .request(
                "thread/metadata/update",
                json!({"threadId": outside, "projectId": to}),
            )
            .await;
        assert_eq!(moved.unwrap()["thread"]["projectId"], now);
        let told = watcher.until_method("thread/project/updated").await;
        assert_eq!(
            told.last().unwrap()["params"],
            json!({"threadId": outside, "projectId": now})
        );
    }

    for (method, params, why) in [
        ("thread/start", json!({"projectId": "none"}), "no project"),
        ("project/read", json!({"projectId": "none"}), "no project"),
        ("project/delete", json!({"projectId": "none"}), "no project"),
        (
            "project/move",
            json!({"projectId": project, "beforeProjectId": "none"}),
            "no project",
        ),
        (
            "thread/metadata/update",
            json!({"threadId": inside, "projectId": "none"}),
            "no project",
        ),
        (
            "project/create",
            json!({"name": " ", "roots": []}),
            "can't be empty",
        ),
        (
            "project/update",
            json!({"projectId": project, "roots": [{"path": "work"}]}),
            "absolute path",
        ),
        (
            "project/update",
            json!({"projectId": project, "roots": [{"path": folder}, {"path": folder}]}),
            "twice",
        ),
        (
            "project/update",
            json!({"projectId": project, "instructions": "x".repeat(32_769)}),
            "at most 32768",
        ),
    ] {
        let (_, message) = refusal(client.request(method, params).await.unwrap_err());
        assert!(message.contains(why), "{method}: {message}");
    }

    let change = json!({"projectId": project, "instructions": " Metric units. "});
    let changed = client.request("project/update", change).await.unwrap();
    assert_eq!(changed["project"]["instructions"], "Metric units.");
    assert_eq!(changed["project"]["metadata"], json!({"icon": "cloud"}));
    let listed = client.request("project/list", json!({})).await.unwrap();
    assert_eq!(listed["data"][0]["id"], project);
    assert_eq!(listed["data"][0]["instructions"], "Metric units.");

    client.request("project/delete", params).await.unwrap();
    let told = watcher
        .until(|l| l["method"] == "thread/project/updated" && l["params"]["threadId"] == *inside)
        .await;
    let last = told.last().unwrap();
    assert_eq!(last["params"]["projectId"], Value::Null, "{last}");
    assert_eq!(listed_ids(&mut client, in_none).await.len(), 3);
    koda.stop().await;
}

/// Changes to projects, and a thread's moves between them, are made in the
/// order they were asked for, by a client that doesn't wait for the answers.
#[tokio::test(flavor = "multi_thread")]
async fn projects_change_in_the_order_asked() {
    let server = model(Vec::new()).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let mut ids = Vec::new();
    for name in ["One", "Two"] {
        let made = client.request("project/create", json!({"name": name, "roots": []}));
        ids.push(made.await.unwrap()["project"]["id"].clone());
    }
    let thread = client.start_thread().await;
    for round in 0..30 {
        let mut asked = Vec::new();
        for (text, project) in [("first", &ids[0]), ("last", &ids[1])] {
            let text = format!("{text} {round}");
            let change = json!({"projectId": ids[0], "instructions": text});
            asked.push(client.send_request("project/update", change).await);
            let to = json!({"threadId": thread, "projectId": project});
            asked.push(client.send_request("thread/metadata/update", to).await);
        }
        for id in asked {
            client.response(id).await.unwrap();
        }
        let listed = client.request("project/list", json!({})).await.unwrap();
        let last = format!("last {round}");
        assert_eq!(listed["data"][0]["instructions"], last);
        let read = client.request("thread/read", json!({"threadId": thread}));
        assert_eq!(read.await.unwrap()["thread"]["projectId"], ids[1]);
    }
    koda.stop().await;
}

/// A thread is told what its project is called, also in one without instructions. The
/// prompt stays as it is while the thread is open, which a prompt cache needs: a new
/// name reaches it when it is next opened.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_knows_its_projects_name() {
    let server = model(vec![text("ok"); 4]).await;
    let koda = Server::start(config(&server), Duration::from_millis(50)).await;
    let mut client = Client::ready(&koda).await;
    let new = json!({"name": "Garden", "roots": []});
    let made = client.request("project/create", new).await.unwrap();
    let project = made["project"]["id"].clone();
    let started = client
        .request("thread/start", json!({"projectId": project}))
        .await
        .unwrap();
    let inside = started["thread"]["id"].as_str().unwrap().to_string();
    let outside = client.start_thread().await;
    let prompt = || json!([{"type": "text", "text": "go"}]);

    run_turn(&mut client, &inside, prompt()).await;
    let change = json!({"projectId": project, "name": "Orchard"});
    client.request("project/update", change).await.unwrap();
    run_turn(&mut client, &inside, prompt()).await;
    run_turn(&mut client, &outside, prompt()).await;
    for method in ["thread/archive", "thread/unarchive", "thread/resume"] {
        let params = json!({"threadId": inside});
        client.request(method, params).await.unwrap();
    }
    run_turn(&mut client, &inside, prompt()).await;

    let requests = chat_requests(&server).await;
    let told: Vec<_> = requests
        .iter()
        .map(|request| request["messages"][0]["content"].to_string())
        .collect();
    let [first, second, other, reopened] = &told[..] else {
        panic!("four turns: {}", told.len());
    };
    assert!(first.contains(r#"- Koda project: \"Garden\""#), "{first}");
    assert_eq!(first, second);
    assert!(!other.contains("Koda project:"));
    assert!(reopened.contains(r#"- Koda project: \"Orchard\""#));
    koda.stop().await;
}

/// A thread is told its project's instructions as they were when it opened: a
/// change reaches it when it is next opened, as does a move to another project.
/// A thread in no project hears nothing of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_instructs_its_threads() {
    let server = model(vec![text("ok"); 5]).await;
    let koda = Server::start(config(&server), Duration::from_millis(50)).await;
    let mut client = Client::ready(&koda).await;
    let new = json!({"name": "Weather app", "roots": [], "instructions": "Metric units."});
    let made = client.request("project/create", new).await.unwrap();
    let project = made["project"]["id"].as_str().unwrap().to_string();
    let started = client
        .request("thread/start", json!({"projectId": project}))
        .await
        .unwrap();
    let inside = started["thread"]["id"].as_str().unwrap().to_string();
    let outside = client.start_thread().await;

    run_turn(
        &mut client,
        &inside,
        json!([{"type": "text", "text": "one"}]),
    )
    .await;
    let change = json!({"projectId": project, "instructions": "Knots."});
    client.request("project/update", change).await.unwrap();
    run_turn(
        &mut client,
        &inside,
        json!([{"type": "text", "text": "two"}]),
    )
    .await;
    run_turn(
        &mut client,
        &outside,
        json!([{"type": "text", "text": "three"}]),
    )
    .await;
    client
        .request(
            "thread/metadata/update",
            json!({"threadId": outside, "projectId": project}),
        )
        .await
        .unwrap();
    for thread in [&inside, &outside] {
        // Archiving closes it.
        for method in ["thread/archive", "thread/unarchive", "thread/resume"] {
            let params = json!({"threadId": thread});
            client.request(method, params).await.unwrap();
        }
        run_turn(
            &mut client,
            thread,
            json!([{"type": "text", "text": "four"}]),
        )
        .await;
    }

    let requests = chat_requests(&server).await;
    let told: Vec<_> = requests
        .iter()
        .map(|request| {
            let prompt = request["messages"][0]["content"].to_string();
            let named = prompt.contains("project \\\"Weather app\\\"");
            (
                named,
                prompt.contains("Metric units."),
                prompt.contains("Knots."),
            )
        })
        .collect();
    let (before, after) = ((true, true, false), (true, false, true));
    let none = (false, false, false);
    assert_eq!(told, [before, before, none, after, after]);
    koda.stop().await;
}

/// A sub-agent and the reviewer work for the thread's project too.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_instructs_its_sub_agents_and_reviewer() {
    let agent = json!({"agent_name": "explore", "prompt": "Find the maps."});
    let server = model_with_agent(
        vec![
            tool_call("a1", "InvokeAgent", agent),
            text("Done."),
            text("Reviewed."),
        ],
        vec![text("Found."), text("Reviewed.")],
    )
    .await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let new = json!({"name": "Weather app", "roots": [], "instructions": "Metric units."});
    let made = client.request("project/create", new).await.unwrap();
    let start = json!({"projectId": made["project"]["id"]});
    let started = client.request("thread/start", start).await.unwrap();
    let thread = started["thread"]["id"].as_str().unwrap().to_string();
    let input = json!([{"type": "text", "text": "Where are the maps?"}]);
    let target = json!({"type": "custom", "instructions": "Look for bugs."});
    for (method, params) in [
        ("turn/start", json!({"threadId": thread, "input": input})),
        (
            "review/start",
            json!({"threadId": thread, "target": target}),
        ),
    ] {
        client.request(method, params).await.unwrap();
        // The agent's turns end too, in a thread of its own.
        let own = |l: &Value| l["method"] == "turn/completed" && l["params"]["threadId"] == thread;
        client.until(own).await;
    }

    let requests = chat_requests(&server).await;
    assert!(requests.len() >= 4, "{}", requests.len());
    for request in &requests {
        let prompt = request["messages"][0]["content"].to_string();
        assert!(prompt.contains("Metric units."), "{prompt}");
    }
    koda.stop().await;
}

/// An open question is the thread's line as long as the server that can take
/// the answer runs: it isn't stored, so one that dies leaves none behind. Said
/// to a client that joins, and gone from the answer that opens it again.
#[tokio::test(flavor = "multi_thread")]
async fn an_open_question_is_a_threads_line_only_while_it_can_be_answered() {
    use koda_state::thread_store::ThreadStore;
    let server = model(vec![
        text("Hello."),
        tool_call("q1", "AskUser", json!({"question": "Which branch?"})),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let input = |text: &str| json!([{"type": "text", "text": text}]);
    run_turn(&mut client, &thread, input("hi")).await;
    let start = json!({"threadId": thread, "input": input("push it")});
    client.request("turn/start", start).await.unwrap();
    let asked = json!({"text": "Which branch?", "needsUser": true});
    let is_asked =
        |l: &Value| l["method"] == "thread/summary/updated" && l["params"]["summary"] == asked;
    client.until(is_asked).await;

    let this = json!({"threadId": thread});
    let listed = client.request("thread/list", json!({})).await.unwrap();
    assert_eq!(listed["data"][0]["summary"], asked);
    let read = client.request("thread/read", this.clone()).await.unwrap();
    assert_eq!(read["thread"]["summary"], asked);
    let mut joins = Client::ready(&koda).await;
    let joined = joins.request("thread/resume", this.clone()).await.unwrap();
    assert_eq!(joined["thread"]["summary"], asked);
    let home = dir.path().join("config");
    let db = koda_state::db::Database::init(&home).await.unwrap();
    let stored = async || db.get_thread(&thread).await.unwrap().unwrap().summary;
    assert_eq!(stored().await, None);

    // Closed with the question open, its turn was stopped.
    for method in ["thread/archive", "thread/unarchive"] {
        client.request(method, this.clone()).await.unwrap();
    }
    assert_eq!(stored().await.unwrap().text, "Stopped.");
    // A line that isn't its turns' is put right in the answer that opens it.
    db.set_thread_summary(&thread, None).await.unwrap();
    let opened = client.request("thread/resume", this).await.unwrap();
    let stopped = json!({"text": "Stopped.", "needsUser": false});
    assert_eq!(opened["thread"]["summary"], stopped);
    koda.stop().await;
}

/// A thread's line for a list: every client hears it, `thread/list` has it once
/// the turn is over, and a rewind brings back the turn's before. A question that
/// ends a turn needs the user as an open one does, until the thread is told
/// more, also when it was closed meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_says_in_a_line_what_it_needs() {
    let asks = json!({
        "recap": "The plan has six steps.",
        "ask": "Start with the maps?",
        "answers": ["Yes"],
    });
    let server = model(vec![
        text("Hello."),
        tool_call("call_1", "WrapUp", asks),
        text("Here is the plan."),
        text(""),
    ])
    .await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let mut watcher = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let line = async |client: &mut Client| {
        let listed = client.request("thread/list", json!({})).await.unwrap();
        listed["data"][0]["summary"].clone()
    };
    assert_eq!(line(&mut client).await, Value::Null);

    let input = |text: &str| json!([{"type": "text", "text": text}]);
    run_turn(&mut client, &thread, input("hi")).await;
    let hello = json!({"text": "Hello.", "needsUser": false});
    assert_eq!(line(&mut client).await, hello);
    let (turn, _) = run_turn(&mut client, &thread, input("plan it")).await;
    let asked = json!({"text": "Start with the maps?", "needsUser": true});
    assert_eq!(line(&mut client).await, asked);
    let is = |line: &Value| {
        let line = json!({"threadId": thread, "summary": line});
        move |l: &Value| l["method"] == "thread/summary/updated" && l["params"] == line
    };
    watcher.until(is(&asked)).await;

    // Closed and opened again, it still asks, until a turn starts.
    for method in ["thread/archive", "thread/unarchive", "thread/resume"] {
        let params = json!({"threadId": thread});
        client.request(method, params).await.unwrap();
    }
    assert_eq!(line(&mut client).await, asked);
    // Answered, it asks no more, even when the model says nothing.
    let (answered, _) = run_turn(&mut client, &thread, input("yes")).await;
    watcher.until(is(&Value::Null)).await;
    assert_eq!(line(&mut client).await, Value::Null);
    let params = json!({"threadId": thread, "beforeTurnId": answered});
    client.request("thread/revert", params).await.unwrap();
    assert_eq!(line(&mut client).await, asked);

    let params = json!({"threadId": thread, "beforeTurnId": turn});
    client.request("thread/revert", params).await.unwrap();
    watcher.until(is(&hello)).await;
    assert_eq!(line(&mut client).await, hello);
    koda.stop().await;
}

/// The ids `thread/list` gives for `params`.
async fn listed_ids(client: &mut Client, params: Value) -> Vec<String> {
    let listed = client.request("thread/list", params).await.unwrap();
    listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|thread| thread["id"].as_str().unwrap().to_string())
        .collect()
}

/// An error's code and message.
fn refusal(error: Value) -> (i64, String) {
    (
        error["code"].as_i64().unwrap(),
        error["message"].as_str().unwrap().to_string(),
    )
}

/// Archived here and brought back by another Koda (`koda unarchive`), a
/// thread is heard again once it is resumed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_unarchived_outside_the_server_is_heard_again() {
    use koda_state::thread_store::ThreadStore;
    let server = model(vec![text("One."), text("Two.")]).await;
    let dir = tempfile::tempdir().unwrap();
    let koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let prompt = json!({"threadId": thread, "input": [{"type": "text", "text": "go"}]});
    client.request("turn/start", prompt.clone()).await.unwrap();
    client.until_method("turn/completed").await;
    client
        .request("thread/archive", json!({"threadId": thread}))
        .await
        .unwrap();
    let db = koda_state::db::Database::init(&dir.path().join("config"))
        .await
        .unwrap();
    db.unarchive_thread(&thread).await.unwrap();

    client
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap();
    client.request("turn/start", prompt).await.unwrap();
    let heard = client.until_method("turn/completed").await;
    assert!(
        heard.iter().any(|l| l.to_string().contains("Two.")),
        "{heard:?}"
    );
    koda.stop().await;
}

/// `thread/archive`, as Codex's `thread/archive`: a thread a client has
/// open is closed in the host, with the threads of its sub-agents, and
/// every connection hears `thread/archived` for each, subscribed or not.
/// It is left out of lists unless archived ones are asked for, still reads
/// and forks, and can't be resumed, in Codex's words, until
/// `thread/unarchive`, which answers with the thread, tells every
/// connection, and doesn't open it: the next `thread/resume` does.
#[tokio::test(flavor = "multi_thread")]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario told in order: archive, list, read, fork, unarchive, resume"
)]
async fn an_archived_thread_is_closed_and_put_away_until_it_is_unarchived() {
    use koda_state::thread_store::{ThreadOrigin, ThreadStore, source};
    let server = model(vec![text("Kept.")]).await;
    let dir = tempfile::tempdir().unwrap();
    let koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let mut owner = Client::ready(&koda).await;
    let mut watcher = Client::ready(&koda).await;
    let thread = owner.start_thread().await;
    owner
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "keep this"}]}),
        )
        .await
        .unwrap();
    owner.until_method("turn/completed").await;
    // The thread of a sub-agent it ran, as core records one.
    let child = koda_state::db::Database::init(&dir.path().join("config"))
        .await
        .unwrap()
        .create_thread_from(
            "explore",
            &dir.path().join("project"),
            &ThreadOrigin {
                source: Some(source::SUB_AGENT.into()),
                parent_thread_id: Some(thread.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let invalid_request = -32600;

    // A client that isn't subscribed archives it.
    let answer = watcher
        .request("thread/archive", json!({"threadId": thread}))
        .await
        .unwrap();
    assert_eq!(answer, json!({}));
    for client in [&mut owner, &mut watcher] {
        let mut heard = client.until_method("thread/archived").await;
        heard.extend(client.until_method("thread/archived").await);
        let archived: Vec<&Value> = heard
            .iter()
            .filter(|l| l["method"] == "thread/archived")
            .map(|l| &l["params"]["threadId"])
            .collect();
        assert_eq!(archived, [thread.as_str(), child.as_str()]);
        // It was closed first: not loaded, as every client hears.
        let closed = heard.iter().any(|l| {
            l["method"] == "thread/status/changed"
                && l["params"] == json!({"threadId": thread, "status": {"type": "notLoaded"}})
        });
        assert!(closed, "{heard:?}");
    }
    let (code, message) = refusal(
        owner
            .request(
                "turn/start",
                json!({"threadId": thread, "input": [{"type": "text", "text": "more"}]}),
            )
            .await
            .unwrap_err(),
    );
    assert!(message.contains("no open thread"), "{code}: {message}");

    // Listed only when archived ones are asked for.
    assert!(listed_ids(&mut watcher, json!({})).await.is_empty());
    assert!(
        listed_ids(&mut watcher, json!({"archived": false}))
            .await
            .is_empty()
    );
    assert_eq!(
        listed_ids(&mut watcher, json!({"archived": true})).await,
        std::slice::from_ref(&thread)
    );

    // Still read, and forked; not resumed, and not archived twice.
    let read = watcher
        .request(
            "thread/read",
            json!({"threadId": thread, "includeTurns": true}),
        )
        .await
        .unwrap();
    assert_eq!(read["thread"]["turns"].as_array().unwrap().len(), 1);
    assert_eq!(read["thread"]["status"], json!({"type": "notLoaded"}));
    let fork = watcher
        .request("thread/fork", json!({"threadId": thread}))
        .await
        .unwrap();
    let fork = fork["thread"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        listed_ids(&mut watcher, json!({})).await,
        std::slice::from_ref(&fork)
    );
    for (method, wanted) in [
        (
            "thread/resume",
            format!(
                "thread {thread} is archived. Run `koda unarchive {thread}` to unarchive it \
                 first."
            ),
        ),
        ("thread/archive", format!("thread {thread} is archived")),
    ] {
        let refused = owner
            .request(method, json!({"threadId": thread}))
            .await
            .unwrap_err();
        assert_eq!(refusal(refused), (invalid_request, wanted), "{method}");
    }

    // Unarchived: answered with the thread, said to everyone, not opened.
    let restored = owner
        .request("thread/unarchive", json!({"threadId": thread}))
        .await
        .unwrap();
    assert_eq!(restored["thread"]["id"], thread.as_str(), "{restored}");
    assert_eq!(
        restored["thread"]["status"],
        json!({"type": "notLoaded"}),
        "{restored}"
    );
    assert_eq!(restored["thread"]["preview"], "keep this", "{restored}");
    for client in [&mut owner, &mut watcher] {
        let mut heard = client.until_method("thread/unarchived").await;
        heard.extend(client.until_method("thread/unarchived").await);
        let restored: Vec<&Value> = heard
            .iter()
            .filter(|l| l["method"] == "thread/unarchived")
            .map(|l| &l["params"]["threadId"])
            .collect();
        assert_eq!(restored, [thread.as_str(), child.as_str()]);
    }
    for (method, id, wanted) in [
        (
            "thread/unarchive",
            thread.as_str(),
            format!("thread {thread} is not archived"),
        ),
        (
            "thread/unarchive",
            fork.as_str(),
            format!("thread {fork} is not archived"),
        ),
        (
            "thread/archive",
            "no-such-thread",
            "no thread \"no-such-thread\"".to_string(),
        ),
    ] {
        let refused = owner
            .request(method, json!({"threadId": id}))
            .await
            .unwrap_err();
        assert_eq!(refusal(refused), (invalid_request, wanted), "{method} {id}");
    }
    assert_eq!(
        listed_ids(&mut watcher, json!({"sortKey": "created_at"})).await,
        [fork, thread.clone()]
    );
    assert!(
        listed_ids(&mut watcher, json!({"archived": true}))
            .await
            .is_empty()
    );

    // And it opens again, with its turn, for a turn of its own.
    let resumed = watcher
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap();
    assert_eq!(resumed["thread"]["turns"].as_array().unwrap().len(), 1);
    watcher
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "and on"}]}),
        )
        .await
        .unwrap();
    let done = watcher.until_method("turn/completed").await;
    assert_eq!(
        done.last().unwrap()["params"]["turn"]["status"],
        "completed"
    );
    koda.stop().await;
}

/// Archiving doesn't wait for a thread to be idle, as Codex's
/// `thread/archive` shuts a running thread down: the turn stops, the
/// approval it was waiting on is withdrawn for its clients, and only then
/// is the thread said to be archived. The turn is stored as interrupted.
#[tokio::test(flavor = "multi_thread")]
async fn archiving_stops_a_running_turn_and_withdraws_its_request() {
    let server = model(vec![write_file("w1", "a.txt"), text("Written.")]).await;
    let dir = tempfile::tempdir().unwrap();
    let koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let mut owner = Client::ready(&koda).await;
    let mut other = Client::ready(&koda).await;
    let thread = owner.start_thread().await;
    owner
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "write it"}]}),
        )
        .await
        .unwrap();
    let asked = owner.until_method("item/toolCall/requestApproval").await;
    let request_id = asked.last().unwrap()["id"].clone();

    other
        .request("thread/archive", json!({"threadId": thread}))
        .await
        .unwrap();
    let heard = owner.until_method("thread/archived").await;
    let of = |method: &str| {
        heard
            .iter()
            .find(|l| l["method"] == method)
            .unwrap_or_else(|| panic!("no {method} before thread/archived: {heard:?}"))
    };
    assert_eq!(
        of("serverRequest/resolved")["params"]["requestId"],
        request_id
    );
    assert_eq!(
        of("turn/completed")["params"]["turn"]["status"],
        "interrupted"
    );
    assert!(
        !dir.path().join("project").join("a.txt").exists(),
        "the command it asked about never ran"
    );

    let read = other
        .request(
            "thread/read",
            json!({"threadId": thread, "includeTurns": true}),
        )
        .await
        .unwrap();
    assert_eq!(
        read["thread"]["turns"][0]["status"], "interrupted",
        "{read}"
    );
    koda.stop().await;
}

/// A thread closed with `method` while its turn is in a call that won't
/// stop: its client hears the turn end, interrupted, before it hears the
/// thread is no longer open, and before `notice`. Koda waits four seconds
/// for the turn, then says its end for it and stops its task, as Codex
/// aborts a task that outlives its grace and still sends `TurnAborted`.
/// Before, the thread was said to be closed first, with its turn still
/// in progress, and the turn's end came a second later.
async fn closing_a_thread_ends_a_turn_that_wont_stop(
    method: &str,
    notice: &str,
) -> (Server, Client, String, tempfile::TempDir) {
    let agent = json!({"agent_name": "task", "prompt": "Write it."});
    let write = json!({"file_path": "a.txt", "content": "one\n"});
    let server = model_with_agent(
        vec![tool_call("c1", "InvokeAgent", agent)],
        vec![tool_call("c2", "Write", write)],
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let writes = StuckWrites::in_project(&dir.path().join("project"));
    let mut owner = Client::ready(&koda).await;
    let mut other = Client::ready(&koda).await;
    let thread = owner.start_thread().await;
    owner
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "edit"}]}),
        )
        .await
        .unwrap();
    // The call is out, and its agent is stuck.
    writes.until_begun().await;

    other
        .request(method, json!({"threadId": thread}))
        .await
        .unwrap();
    let heard = owner.until_method(notice).await;
    let at = |what: &dyn Fn(&Value) -> bool| heard.iter().position(what);
    let own = |l: &Value| thread_of(l) == Some(&thread);
    let ended_at = at(&|l| own(l) && l["method"] == "turn/completed")
        .unwrap_or_else(|| panic!("no turn/completed before {notice}: {heard:?}"));
    let closed_at = at(&|l| {
        own(l)
            && l["method"] == "thread/status/changed"
            && l["params"]["status"]["type"] == "notLoaded"
    })
    .unwrap_or_else(|| panic!("never said to be closed: {heard:?}"));
    assert!(
        ended_at < closed_at,
        "closed with its turn still running: {heard:?}"
    );
    let ended = &heard[ended_at];
    assert_eq!(ended["params"]["turn"]["status"], "interrupted", "{ended}");
    assert!(
        ended["params"]["turn"]["error"]["message"]
            .as_str()
            .is_some_and(|why| why.contains("did not stop")),
        "{ended}"
    );
    // The call's item is closed with the turn.
    assert!(
        heard
            .iter()
            .any(|l| l["method"] == "item/completed" && l["params"]["item"]["id"] == "c1"),
        "{heard:?}"
    );
    (koda, other, thread, dir)
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_ends_a_turn_that_wont_stop_before_it_says_archived() {
    if !koda_sandbox::is_available() {
        koda_sandbox::skip_test("a write that gets stuck needs the kernel sandbox");
        return;
    }
    let (koda, mut other, thread, _files) =
        closing_a_thread_ends_a_turn_that_wont_stop("thread/archive", "thread/archived").await;
    // Stored as it was said.
    let read = other
        .request(
            "thread/read",
            json!({"threadId": thread, "includeTurns": true}),
        )
        .await
        .unwrap();
    assert_eq!(
        read["thread"]["turns"][0]["status"], "interrupted",
        "{read}"
    );
    koda.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_ends_a_turn_that_wont_stop_before_it_says_deleted() {
    if !koda_sandbox::is_available() {
        koda_sandbox::skip_test("a write that gets stuck needs the kernel sandbox");
        return;
    }
    let (koda, _other, _thread, _files) =
        closing_a_thread_ends_a_turn_that_wont_stop("thread/delete", "thread/deleted").await;
    koda.stop().await;
}

/// `thread/list` covers every folder unless told one, leaves out what a
/// person didn't start unless asked, and pages from the last thread.
#[tokio::test(flavor = "multi_thread")]
async fn threads_are_listed_across_folders_by_kind() {
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let dir = koda._dir.as_ref().unwrap().path().to_path_buf();
    let other = dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let mut client = Client::ready(&koda).await;
    let here = client.start_thread().await;
    let started = client
        .request("thread/start", json!({"cwd": other}))
        .await
        .unwrap();
    let there = started["thread"]["id"].as_str().unwrap().to_string();
    // A folder is listed by the `cwd` its threads report: links aren't
    // followed.
    let other = started["thread"]["cwd"].as_str().unwrap().to_string();
    let side = client
        .request("thread/fork", json!({"threadId": here, "ephemeral": true}))
        .await
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let ids = |listed: &Value| -> Vec<String> {
        listed["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap().to_string())
            .collect()
    };
    let all = client.request("thread/list", json!({})).await.unwrap();
    let listed = ids(&all);
    assert!(listed.contains(&here) && listed.contains(&there), "{all}");
    assert!(
        !listed.contains(&side),
        "an ephemeral thread isn't listed: {all}"
    );
    assert_eq!(all["data"][0]["source"], "appServer", "{all}");
    assert_eq!(all["data"][0]["model"], "stub", "{all}");

    let one_folder = client
        .request("thread/list", json!({"cwd": other}))
        .await
        .unwrap();
    assert_eq!(ids(&one_folder), std::slice::from_ref(&there));
    let both = client
        .request(
            "thread/list",
            json!({"cwd": [other, all["data"][1]["cwd"]]}),
        )
        .await
        .unwrap();
    assert_eq!(ids(&both).len(), 2, "{both}");

    // Nothing here came from `koda exec`.
    let exec = client
        .request("thread/list", json!({"sourceKinds": ["exec"]}))
        .await
        .unwrap();
    assert!(ids(&exec).is_empty(), "{exec}");

    // One per page, oldest first: the second page goes on from the first.
    let page = json!({"limit": 1, "sortDirection": "asc", "sortKey": "created_at"});
    let first = client.request("thread/list", page.clone()).await.unwrap();
    assert_eq!(ids(&first).len(), 1);
    let mut next = page;
    next["cursor"] = first["nextCursor"].clone();
    let second = client.request("thread/list", next).await.unwrap();
    assert_eq!(ids(&second).len(), 1);
    assert_ne!(ids(&first), ids(&second));
    assert!(second["nextCursor"].is_null(), "{second}");
    koda.stop().await;
}

// ── thread/search ──────────────────────────────────────────────────────

/// Run a turn in `thread` with `input` to its end: its id, and what the
/// client was sent of it.
async fn run_turn(client: &mut Client, thread: &str, input: Value) -> (String, Vec<Value>) {
    let started = client
        .request("turn/start", json!({"threadId": thread, "input": input}))
        .await
        .unwrap();
    let turn = started["turn"]["id"].as_str().unwrap().to_string();
    (turn, client.until_method("turn/completed").await)
}

/// [`run_turn`] with a typed prompt.
async fn say(client: &mut Client, thread: &str, prompt: &str) -> (String, Vec<Value>) {
    run_turn(client, thread, json!([{"type": "text", "text": prompt}])).await
}

/// What `thread/search` found for `params`: each thread's id.
fn found_ids(found: &Value) -> Vec<String> {
    found["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| result["thread"]["id"].as_str().unwrap().to_string())
        .collect()
}

/// The model is told that a message was dictated, with that message and in every later
/// request the same, which a prompt cache needs. No one else is: not the clients that
/// show the thread, its preview or a search. The item says that it was dictated, for a
/// client that puts the prompt back in its box. A text can't say so of itself, and a
/// rewind takes the note with the message.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_model_is_told_that_a_message_was_dictated() {
    let note = koda_core::context_notes::DICTATED;
    let server = model(vec![text("ok"); 3]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let dictated = json!({
        "type": "text", "text": "Push the kernel", "typed": true, "dictated": true,
        // One that this Koda doesn't know, as this one is to an older Koda.
        "sung": true,
    });
    let (turn, lines) = run_turn(&mut client, &thread, json!([dictated])).await;
    let item = lines
        .iter()
        .find(|line| line["params"]["item"]["type"] == "userMessage")
        .unwrap();
    let kept = json!([{"type": "text", "text": "Push the kernel", "dictated": true}]);
    assert_eq!(item["params"]["item"]["content"], kept);
    let search = json!({"searchTerm": "sounds the same. Take the meaning"});
    let found = client.request("thread/search", search).await.unwrap();
    assert_eq!(found["data"], json!([]), "{found}");
    // As a page or a file that is pasted may hold it.
    let pasted = format!("Read this:\n{note}\n\"dictated\": true");
    let typed = json!([{"type": "text", "text": pasted, "typed": true}]);
    let (_, more) = run_turn(&mut client, &thread, typed).await;
    assert!(
        !more
            .iter()
            .any(|line| line.to_string().contains("\"dictated\":true"))
    );

    let sent = |request: &Value| {
        let messages = request["messages"].as_array().unwrap().clone();
        let of_user = messages.into_iter().filter(|one| one["role"] == "user");
        of_user
            .map(|one| one["content"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let requests = chat_requests(&server).await;
    let first = sent(&requests[0]);
    let told = format!("Push the kernel\n\n{note}");
    assert!(first.last().unwrap().ends_with(&told), "{first:?}");
    let second = sent(&requests[1]);
    assert_eq!(second[..first.len()], first);
    let last = second.last().unwrap();
    assert!(last.ends_with("\"dictated\": true"), "{last}");

    for line in &lines {
        assert!(
            !line.to_string().contains("may be written as another"),
            "{line}"
        );
    }
    let listed = client.request("thread/list", json!({})).await.unwrap();
    assert_eq!(listed["data"][0]["preview"], "Push the kernel");
    let revert = json!({"threadId": thread, "beforeTurnId": turn});
    client.request("thread/revert", revert).await.unwrap();
    let typed = json!([{"type": "text", "text": "Hello", "typed": true}]);
    run_turn(&mut client, &thread, typed).await;
    let requests = chat_requests(&server).await;
    assert!(
        !requests[2]
            .to_string()
            .contains("may be written as another")
    );
    koda.stop().await;
}

/// A picture sent with dictated words goes with them, now and in later turns, and the
/// note after the words.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dictated_message_keeps_its_picture() {
    let server = model(vec![text("A cat."), text("Grey.")]).await;
    let mut config = config(&server);
    let takes = [
        koda_config::InputModality::Text,
        koda_config::InputModality::Image,
    ];
    config.input_modalities = Some(takes.to_vec());
    let koda = Server::start(config, Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let input = json!([
        {"type": "text", "text": "What is in it?", "dictated": true},
        {"type": "image", "url": format!("data:image/png;base64,{png}")},
    ]);
    run_turn(&mut client, &thread, input).await;
    let input = json!([{"type": "text", "text": "Which color?"}]);
    run_turn(&mut client, &thread, input).await;
    let note = koda_core::context_notes::DICTATED;
    for request in chat_requests(&server).await {
        let messages = request["messages"].as_array().unwrap();
        let asked = messages.iter().find(|one| one["role"] == "user").unwrap();
        assert!(asked.to_string().contains(png), "{asked}");
        let parts = asked["content"].as_array().unwrap();
        let told = format!("What is in it?\n\n{note}");
        let has = |part: &Value| part["text"].as_str().is_some_and(|t| t.ends_with(&told));
        assert!(parts.iter().any(has), "{asked}");
    }
    koda.stop().await;
}

/// `thread/search` finds what the user typed, what the model answered and
/// what a tool was called with, in either case, once per thread at the
/// first place it was said; a tool's output only when asked; and never the
/// contents of a file attached to a prompt.
#[tokio::test(flavor = "multi_thread")]
async fn a_search_finds_what_a_thread_said_and_where() {
    let server = model(vec![
        text("The Heliotrope setting lives in config.toml."),
        text("Shown: heliotrope, again."),
        read_file("call-read", "log.txt"),
        text("It is read."),
    ])
    .await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let project = koda._dir.as_ref().unwrap().path().join("project");
    std::fs::write(project.join("log.txt"), "the vermilion line\n").unwrap();
    std::fs::write(project.join("notes.txt"), "a periwinkle note\n").unwrap();
    let mut client = Client::ready(&koda).await;

    let talk = client.start_thread().await;
    let (first_turn, first) = say(&mut client, &talk, "Where is the heliotrope configured?").await;
    let item_of = |lines: &[Value], kind: &str| {
        lines
            .iter()
            .find(|l| l["method"] == "item/completed" && l["params"]["item"]["type"] == kind)
            .unwrap_or_else(|| panic!("no {kind} in {lines:?}"))["params"]["item"]["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (asked, answered) = (
        item_of(&first, "userMessage"),
        item_of(&first, "agentMessage"),
    );
    say(&mut client, &talk, "show the heliotrope again").await;

    let work = client.start_thread().await;
    run_turn(
        &mut client,
        &work,
        json!([
            {"type": "text", "text": "read the log"},
            {"type": "mention", "name": "notes.txt", "path": "notes.txt"},
        ]),
    )
    .await;
    // The model was sent the attached file, so it is in the thread's
    // stored messages.
    let sent = chat_requests(&server).await;
    assert!(
        sent.iter()
            .any(|request| request.to_string().contains("a periwinkle note")),
        "{sent:?}"
    );

    // One result for the thread, at the first of its three mentions.
    let found = client
        .request("thread/search", json!({"searchTerm": "  HELIOTROPE "}))
        .await
        .unwrap();
    assert_eq!(found["data"].as_array().unwrap().len(), 1, "{found}");
    let result = &found["data"][0];
    assert_eq!(result["thread"]["id"], talk.as_str(), "{found}");
    assert_eq!(
        result["thread"]["preview"],
        "Where is the heliotrope configured?"
    );
    assert_eq!(result["matched"], "user", "{found}");
    assert_eq!(result["turnId"], first_turn.as_str(), "{found}");
    assert_eq!(result["itemId"], asked.as_str(), "{found}");
    assert_eq!(result["snippet"], "Where is the heliotrope configured?");
    assert!(found["nextCursor"].is_null(), "{found}");

    let found = client
        .request(
            "thread/search",
            json!({"searchTerm": "lives in CONFIG.toml"}),
        )
        .await
        .unwrap();
    assert_eq!(found_ids(&found), std::slice::from_ref(&talk), "{found}");
    assert_eq!(found["data"][0]["matched"], "assistant", "{found}");
    assert_eq!(found["data"][0]["itemId"], answered.as_str(), "{found}");
    assert_eq!(
        found["data"][0]["snippet"],
        "The Heliotrope setting lives in config.toml."
    );

    // A tool's call is searched; what it returned, only when asked.
    let found = client
        .request("thread/search", json!({"searchTerm": "log.txt"}))
        .await
        .unwrap();
    assert_eq!(found_ids(&found), std::slice::from_ref(&work), "{found}");
    assert_eq!(found["data"][0]["matched"], "toolCall", "{found}");
    assert_eq!(found["data"][0]["itemId"], "call-read", "{found}");
    assert_eq!(found["data"][0]["snippet"], "Read file_path log.txt");
    let found = client
        .request("thread/search", json!({"searchTerm": "vermilion"}))
        .await
        .unwrap();
    assert_eq!(
        found["data"],
        json!([]),
        "tool output isn't searched unasked"
    );
    let found = client
        .request(
            "thread/search",
            json!({"searchTerm": "vermilion", "includeToolOutput": true}),
        )
        .await
        .unwrap();
    assert_eq!(found_ids(&found), std::slice::from_ref(&work), "{found}");
    assert_eq!(found["data"][0]["matched"], "toolOutput", "{found}");
    assert_eq!(found["data"][0]["itemId"], "call-read", "{found}");
    assert!(
        found["data"][0]["snippet"]
            .as_str()
            .unwrap()
            .contains("the vermilion line"),
        "{found}"
    );

    // The attached file is no part of what the user typed.
    let found = client
        .request(
            "thread/search",
            json!({"searchTerm": "periwinkle", "includeToolOutput": true}),
        )
        .await
        .unwrap();
    assert_eq!(found["data"], json!([]), "{found}");

    // A term is required, and a cursor is one of its own.
    for term in ["", "  \n"] {
        let (code, message) = refusal(
            client
                .request("thread/search", json!({"searchTerm": term}))
                .await
                .unwrap_err(),
        );
        assert_eq!(code, -32600, "{message}");
        assert!(message.contains("non-empty searchTerm"), "{message}");
    }
    let (code, message) = refusal(
        client
            .request(
                "thread/search",
                json!({"searchTerm": "heliotrope", "cursor": "nope"}),
            )
            .await
            .unwrap_err(),
    );
    assert_eq!(code, -32600, "{message}");
    assert!(
        message.contains("not a cursor from thread/search"),
        "{message}"
    );
    koda.stop().await;
}

/// `thread/search` covers the threads `thread/list` would: every folder
/// unless told one, a person's threads unless asked for a sub-agent's, an
/// archived thread only when asked, an ephemeral one never. It pages from
/// its last thread, in the list's order. A thread from before turn
/// records is found in its messages.
#[tokio::test(flavor = "multi_thread")]
async fn a_search_covers_the_threads_a_list_would() {
    use koda_state::thread_store::{Role, ThreadOrigin, ThreadStore, source};
    let server = model(vec![text("One."), text("Two."), text("Three.")]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let dir = koda._dir.as_ref().unwrap().path().to_path_buf();
    let other = dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let mut client = Client::ready(&koda).await;

    let here = client.start_thread().await;
    say(&mut client, &here, "the quokka, here").await;
    let started = client
        .request("thread/start", json!({"cwd": other}))
        .await
        .unwrap();
    let there = started["thread"]["id"].as_str().unwrap().to_string();
    let other = started["thread"]["cwd"].as_str().unwrap().to_string();
    say(&mut client, &there, "the quokka, there").await;
    let put_away = client.start_thread().await;
    say(&mut client, &put_away, "the quokka, put away").await;
    client
        .request("thread/archive", json!({"threadId": put_away}))
        .await
        .unwrap();
    // A side conversation with all `here` said.
    let side = client
        .request("thread/fork", json!({"threadId": here, "ephemeral": true}))
        .await
        .unwrap();
    assert_eq!(
        side["thread"]["turns"].as_array().unwrap().len(),
        1,
        "{side}"
    );

    // A sub-agent's thread and one from before turn records, as core
    // stored them: messages, and no turns.
    let db = koda_state::db::Database::init(&dir.join("config"))
        .await
        .unwrap();
    let project = dir.join("project");
    let child = db
        .create_thread_from(
            "explore",
            &project,
            &ThreadOrigin {
                source: Some(source::SUB_AGENT.into()),
                parent_thread_id: Some(here.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let older = db.create_thread("default", &project).await.unwrap();
    for (thread, prompt) in [
        (&child, "find the quokka"),
        (&older, "an older Quokka question"),
    ] {
        db.insert_message(thread, &Role::User, Some(prompt), None, None, None)
            .await
            .unwrap();
        db.insert_message(thread, &Role::Assistant, Some("Found."), None, None, None)
            .await
            .unwrap();
    }

    let search = |extra: Value| {
        let mut params = json!({"searchTerm": "quokka", "sortDirection": "asc"});
        params
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        params
    };
    let found = client
        .request("thread/search", search(json!({})))
        .await
        .unwrap();
    assert_eq!(
        found_ids(&found),
        [here.clone(), there.clone(), older.clone()],
        "{found}"
    );
    // The older thread's turn is the one rebuilt from its messages.
    let rebuilt = client
        .request(
            "thread/read",
            json!({"threadId": older, "includeTurns": true}),
        )
        .await
        .unwrap();
    let rebuilt = &rebuilt["thread"]["turns"][0];
    assert_eq!(found["data"][2]["matched"], "user", "{found}");
    assert_eq!(found["data"][2]["turnId"], rebuilt["id"], "{found}");
    assert_eq!(
        found["data"][2]["itemId"], rebuilt["items"][0]["id"],
        "{found}"
    );
    assert_eq!(found["data"][2]["snippet"], "an older Quokka question");

    let archived = client
        .request("thread/search", search(json!({"archived": true})))
        .await
        .unwrap();
    assert_eq!(found_ids(&archived), [put_away], "{archived}");
    let sub_agents = client
        .request(
            "thread/search",
            search(json!({"sourceKinds": ["subAgent"]})),
        )
        .await
        .unwrap();
    assert_eq!(found_ids(&sub_agents), [child], "{sub_agents}");
    let one_folder = client
        .request("thread/search", search(json!({"cwd": other})))
        .await
        .unwrap();
    assert_eq!(
        found_ids(&one_folder),
        std::slice::from_ref(&there),
        "{one_folder}"
    );

    // One per page: each goes on from the one before, to the end.
    let mut paged = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let mut page = search(json!({"limit": 1}));
        if !cursor.is_null() {
            page["cursor"] = cursor;
        }
        let found = client.request("thread/search", page).await.unwrap();
        assert_eq!(found["data"].as_array().unwrap().len(), 1, "{found}");
        paged.extend(found_ids(&found));
        cursor = found["nextCursor"].clone();
        if cursor.is_null() {
            break;
        }
        assert!(paged.len() < 3, "a page after the last: {found}");
    }
    assert_eq!(paged, [here, there.clone(), older]);

    // `thread/list` takes a term too, for a thread's name and first
    // prompt, not what was answered in it.
    let listed = listed_ids(&mut client, json!({"searchTerm": " QUOKKA, THERE "})).await;
    assert_eq!(listed, [there]);
    let listed = listed_ids(&mut client, json!({"searchTerm": "Two."})).await;
    assert!(listed.is_empty(), "{listed:?}");
    koda.stop().await;
}

/// Started with an idle exit, as the TUI starts it, the server stops once
/// it has had no client and no work that long, and not while a client is
/// connected.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_with_an_idle_exit_stops_once_idle() {
    let server = model(vec![]).await;
    let mut koda = Server::start_with(
        config(&server),
        Options {
            unload_delay: Some(Duration::from_secs(60)),
            // Also the time the client below has to connect once the server
            // is up, so not a short one.
            idle_exit: Some(Duration::from_secs(2)),
            managed: false,
            approval_wait: None,
            ..Options::default()
        },
    )
    .await;
    let client = Client::ready(&koda).await;
    // Twice the idle exit: it would have stopped by now.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(
        !koda.served.is_finished(),
        "not while a client is connected"
    );
    drop(client);
    tokio::time::timeout(WAIT, &mut koda.served)
        .await
        .expect("koda serve didn't stop when idle")
        .unwrap()
        .unwrap();
    assert!(!koda.socket.exists());
}

/// An agent left running in the background is work: the server isn't idle
/// before it is done, however long its thread would stay open after that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_with_an_idle_exit_waits_for_a_background_agent() {
    const AGENT_THINKS: Duration = Duration::from_secs(6);
    let server = model_with_agent(
        vec![background_agent("Audit the code."), text("Started.")],
        vec![text("Audit done.").set_delay(AGENT_THINKS)],
    )
    .await;
    let mut koda = Server::start_with(
        config(&server),
        Options {
            unload_delay: Some(Duration::from_secs(3600)),
            idle_exit: Some(Duration::from_secs(2)),
            managed: false,
            approval_wait: None,
            ..Options::default()
        },
    )
    .await;
    let mut client = Client::ready(&koda).await;
    with_background_agent(&mut client, &server).await;
    drop(client);
    tokio::time::timeout(WAIT, &mut koda.served)
        .await
        .expect("koda serve didn't stop when idle")
        .unwrap()
        .unwrap();
    let told = chat_requests(&server).await.iter().any(|body| {
        !koda_test_utils::openai::is_sub_agent_request(body)
            && body["messages"].to_string().contains("Audit done.")
    });
    assert!(told, "the server stopped under its agent");
}

/// A client that stops reading (a TUI suspended with `Ctrl+Z`) is let go
/// once its messages pile up, as Codex drops a slow socket client, instead
/// of the server keeping them all; its thread stays open for the next
/// client.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_stops_reading_is_let_go_and_its_thread_goes_on() {
    const ASKED: usize = 30_000;
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut stuck = Client::ready(&koda).await;
    let thread = stuck.start_thread().await;

    // It asks and asks, and reads none of the answers.
    for id in 0..ASKED {
        let line =
            json!({"jsonrpc": "2.0", "id": 1_000 + id, "method": "state/read", "params": {}});
        if stuck
            .input
            .write_all(format!("{line}\n").as_bytes())
            .await
            .is_err()
        {
            break;
        }
    }

    // What its socket already held, then the end, well short of every
    // answer. The last line may be cut off.
    let mut answers = 0;
    let mut line = String::new();
    loop {
        line.clear();
        let read = tokio::time::timeout(WAIT, stuck.output.read_line(&mut line))
            .await
            .expect("the stuck client was never let go");
        match read {
            Ok(0) | Err(_) => break,
            Ok(_) => answers += usize::from(line.contains("\"result\"")),
        }
    }
    assert!(answers < ASKED, "{answers} answers: the client was kept");

    // Its thread is still open: the next client attaches to it.
    let mut other = Client::ready(&koda).await;
    let attached = other
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap();
    assert_eq!(attached["thread"]["id"], thread.as_str());
    assert!(
        other.seen().iter().all(|l| l["method"] != "thread/started"),
        "attached, not started again"
    );
    koda.stop().await;
}

/// A message over 64 MiB, as Codex's WebSocket limit, is refused and ends
/// its connection rather than being read whole; other clients carry on.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_over_the_limit_ends_its_connection() {
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut big = Client::ready(&koda).await;
    // A megabyte past the limit: the server reads the rest and drops it
    // until this client closes, so the error is followed by the end and not
    // (on Linux) by a reset.
    let chunk = vec![b'a'; 1 << 20];
    for _ in 0..65 {
        if big.input.write_all(&chunk).await.is_err() {
            break;
        }
    }
    let refused = big.read().await.expect("an error before the end");
    assert_eq!(refused["error"]["code"], -32600, "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("64 MiB"),
        "{refused}"
    );
    assert_eq!(big.read().await, None, "the connection ends");

    let mut other = Client::ready(&koda).await;
    other.start_thread().await;
    koda.stop().await;
}

/// A client that joins while the model's reply is still streaming is
/// answered with the message as it stands, its text so far, then hears the
/// rest of it as it streams, so the two make the reply once, nothing
/// doubled or dropped, as Codex merges a thread's active turn into
/// `thread/resume`. The other join test joins at an approval, with no text
/// open. A second client whose join races the rest of the stream ends
/// with the same text: the join is answered in its place among the
/// thread's messages, so what streamed before it is in the answer and
/// what streamed after is heard.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_joins_while_the_reply_streams_gets_the_text_so_far_then_the_rest() {
    let whole = "The answer, after some thought, is forty-two.";
    // One piece before the pause, so its text reaches the clients as one
    // delta: Koda holds back a piece's last few bytes in case a tag
    // straddles two pieces, so that delta is only part of the piece.
    let model = PausedModel::start(
        &["The answer, after some thought, is "],
        &["forty", "-two", "."],
    )
    .await;
    let koda = Server::start(config_at(model.url.clone()), Duration::from_secs(60)).await;
    let mut first = Client::ready(&koda).await;
    let thread = first.start_thread().await;
    first
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "what is it?"}]}),
        )
        .await
        .unwrap();
    // The reply has streamed as far as it goes until the model goes on.
    let mut heard = first.until_method("item/agentMessage/delta").await;
    let item = heard.last().unwrap()["params"]["itemId"]
        .as_str()
        .unwrap()
        .to_string();
    let so_far = streamed(&heard, &item);
    assert!(
        !so_far.is_empty() && so_far.len() < whole.len() && whole.starts_with(&so_far),
        "{so_far:?}"
    );

    let mut joiner = Client::ready(&koda).await;
    let joined = joiner
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap();
    assert!(
        joiner
            .seen()
            .iter()
            .all(|l| thread_of(l) != Some(thread.as_str()) || is_broadcast(l)),
        "nothing of the turn before the answer"
    );
    let turn = joined["thread"]["turns"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(turn["status"], "inProgress", "{turn}");
    let message = turn["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == item.as_str())
        .unwrap_or_else(|| panic!("the open message isn't in the turn: {turn}"));
    assert_eq!(message["type"], "agentMessage", "{message}");
    assert_eq!(message["text"], so_far, "the text so far: {message}");
    assert!(message["completedAtMs"].is_null(), "still open: {message}");

    // This one's join races the rest of the reply.
    let mut racer = Client::ready(&koda).await;
    let join = racer
        .send_request("thread/resume", json!({"threadId": thread}))
        .await;
    model.release();
    let raced = racer.response(join).await.unwrap();
    assert_eq!(
        streamed(&racer.seen(), &item),
        "",
        "no delta before the answer"
    );
    let raced_turn = raced["thread"]["turns"].as_array().unwrap().last().unwrap();
    let raced_text = raced_turn["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == item.as_str())
        .and_then(|i| i["text"].as_str())
        .unwrap_or_else(|| panic!("the message isn't in the turn: {raced_turn}"))
        .to_string();
    let raced_rest = if raced_turn["status"] == "inProgress" {
        racer.until_method("turn/completed").await
    } else {
        Vec::new()
    };
    assert_eq!(
        raced_text + &streamed(&raced_rest, &item),
        whole,
        "answered with {raced_turn}, then heard {raced_rest:?}"
    );

    // The rest reaches the first joiner once, the message's start not again.
    let rest = joiner.until_method("turn/completed").await;
    assert_eq!(
        format!("{so_far}{}", streamed(&rest, &item)),
        whole,
        "{rest:?}"
    );
    assert!(
        !rest
            .iter()
            .any(|l| l["method"] == "item/started" && l["params"]["item"]["id"] == item.as_str()),
        "{rest:?}"
    );
    let completed = rest
        .iter()
        .find(|l| l["method"] == "item/completed" && l["params"]["item"]["id"] == item.as_str())
        .unwrap_or_else(|| panic!("the message never completed: {rest:?}"));
    assert_eq!(completed["params"]["item"]["text"], whole, "{completed}");
    heard.extend(first.until_method("turn/completed").await);
    assert_eq!(
        streamed(&heard, &item),
        whole,
        "the first client heard it all"
    );
    koda.stop().await;
}

/// A turn goes on when its only client disconnects while the reply
/// streams, as a Codex thread runs on without subscribers: it finishes with
/// nobody connected, and a client that connects afterwards finds the whole
/// reply and the turn completed, not interrupted or cut off where the
/// client left. The thread is closed and opened again first, so the turn
/// comes from what was stored, not from memory.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_whose_client_leaves_mid_stream_finishes_for_the_next_client() {
    // Longer than the few bytes Koda holds back, so some of it is heard.
    let model =
        PausedModel::start(&["The first half of the reply, "], &["and ", "the rest."]).await;
    let koda = Server::start(config_at(model.url.clone()), Duration::from_millis(300)).await;
    let mut watcher = Client::ready(&koda).await;
    let mut first = Client::ready(&koda).await;
    let thread = first.start_thread().await;
    first
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "go on"}]}),
        )
        .await
        .unwrap();
    first.until_method("item/agentMessage/delta").await;
    drop(first);
    // A round trip on another connection, so the server has had the time
    // to see the first one close before the reply goes on.
    watcher.request("state/read", json!({})).await.unwrap();
    model.release();

    // With no client, the turn ends, and the thread then closes.
    let mut statuses = Vec::new();
    while statuses.last() != Some(&json!({"type": "notLoaded"})) {
        let heard = watcher.until_method("thread/status/changed").await;
        let last = heard.last().unwrap();
        assert_eq!(thread_of(last), Some(thread.as_str()), "{last}");
        statuses.push(last["params"]["status"].clone());
    }
    assert_eq!(
        statuses[statuses.len() - 2],
        json!({"type": "idle"}),
        "{statuses:?}"
    );

    let mut next = Client::ready(&koda).await;
    let opened = next
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap();
    // Opened from the store: `thread/started` is said, before or after
    // the answer, as the two travel apart.
    next.until(|l| l["method"] == "thread/started" && thread_of(l) == Some(thread.as_str()))
        .await;
    let turns = opened["thread"]["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 1, "{opened}");
    assert_eq!(turns[0]["status"], "completed", "{opened}");
    let items = turns[0]["items"].as_array().unwrap();
    let kinds: Vec<&str> = items.iter().map(|i| i["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["userMessage", "agentMessage"], "{opened}");
    assert_eq!(
        items[1]["text"], "The first half of the reply, and the rest.",
        "{opened}"
    );
    koda.stop().await;
}

/// Each connection is told of the config file's problems right after its
/// `initialize` answer, a second connection as well as the first, as Codex
/// sends `configWarning` to each client it initializes. The host says them
/// once, when the server starts, so a server that only passed them on
/// would warn whoever was connected then and nobody after.
#[tokio::test(flavor = "multi_thread")]
async fn every_connection_is_warned_about_the_config_file() {
    let server = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config").join("config.toml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "modle = \"stub\"\n").unwrap();
    let koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let warnings = |lines: &[Value]| -> Vec<Value> {
        lines
            .iter()
            .filter(|l| l["method"] == "configWarning")
            .map(|l| l["params"].clone())
            .collect()
    };

    // The first may be told after its answer or as the host says it, so
    // it waits for the warning, as long as for any other message.
    let mut first = Client::ready(&koda).await;
    let heard = tokio::time::timeout(WAIT, first.until_method("configWarning"))
        .await
        .expect("the first connection was never warned");
    let warning = heard.last().unwrap()["params"].clone();
    assert!(
        warning["summary"].as_str().unwrap().contains("`modle`"),
        "{warning}"
    );
    assert_eq!(warning["path"], file.display().to_string(), "{warning}");
    first.request("state/read", json!({})).await.unwrap();
    assert_eq!(warnings(&first.seen()), Vec::<Value>::new(), "said once");

    // The second connection: after its answer, before anything it asks next.
    let mut second = Client::connect(&koda).await;
    let init = second
        .send_request(
            "initialize",
            json!({"clientInfo": {"name": "second", "version": "0"}}),
        )
        .await;
    second.response(init).await.unwrap();
    assert_eq!(warnings(&second.seen()), Vec::<Value>::new(), "not before");
    second.request("state/read", json!({})).await.unwrap();
    assert_eq!(warnings(&second.seen()), [warning]);

    // Put right since, it isn't told of again.
    std::fs::write(&file, "model_context_window = 100000\n").unwrap();
    let mut third = Client::ready(&koda).await;
    third.request("state/read", json!({})).await.unwrap();
    assert_eq!(warnings(&third.seen()), Vec::<Value>::new());
    koda.stop().await;
}

/// A mistake in the `config` a client starts a thread with is the client's, and
/// is told as its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_threads_config_with_a_mistake_is_an_invalid_request() {
    let server = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let given = json!({"config": {"model_providers.lmstudio.base_url": "http://x"}});
    let refused = client.request("thread/start", given).await.unwrap_err();
    assert_eq!(refused["code"], -32600, "{refused}");
    let message = refused["message"].as_str().unwrap();
    assert!(
        message.starts_with("config model_providers.lmstudio: "),
        "{message}"
    );
    koda.stop().await;
}

/// The bytes of every `command/exec/outputDelta` for `process` in `lines`.
fn exec_output(lines: &[Value], process: &str) -> String {
    use base64::Engine as _;
    let bytes: Vec<u8> = lines
        .iter()
        .filter(|l| {
            l["method"] == "command/exec/outputDelta" && l["params"]["processId"] == process
        })
        .flat_map(|l| {
            base64::engine::general_purpose::STANDARD
                .decode(l["params"]["deltaBase64"].as_str().unwrap())
                .unwrap()
        })
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `command/exec` in a terminal, as Codex's: output streamed to the
/// connection that started it, typing taken with `command/exec/write`, the
/// answer once it exits; nothing to another connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_runs_a_command_in_a_terminal() {
    use base64::Engine as _;
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let folder = tempfile::tempdir().unwrap();
    let mut client = Client::ready(&koda).await;
    let mut other = Client::ready(&koda).await;
    let id = client
        .send_request(
            "command/exec",
            json!({
                "command": ["sh", "-c", "read x; echo got:$x"],
                "processId": "term-1",
                "tty": true,
                "disableTimeout": true,
                "size": {"rows": 24, "cols": 80},
                "cwd": folder.path().canonicalize().unwrap().display().to_string(),
                "sandboxPolicy": {"type": "dangerFullAccess"},
            }),
        )
        .await;
    let typed = base64::engine::general_purpose::STANDARD.encode("hello\n");
    let wrote = client
        .request(
            "command/exec/write",
            json!({"processId": "term-1", "deltaBase64": typed}),
        )
        .await;
    assert_eq!(wrote, Ok(json!({})));
    let answer = client.response(id).await.unwrap();
    assert_eq!(answer["exitCode"], 0, "{answer}");
    let lines = client.seen();
    assert!(
        exec_output(&lines, "term-1").contains("got:hello"),
        "{lines:?}"
    );
    // The other connection heard none of it, and can't type into it.
    let refused = other
        .request("command/exec/terminate", json!({"processId": "term-1"}))
        .await;
    assert!(refused.is_err(), "{refused:?}");
    assert!(exec_output(&other.seen(), "term-1").is_empty());
}

/// Keys sent one request each, without waiting for answers, as the app's
/// Terminal sends them, arrive in the order sent: Codex runs one process's
/// requests in order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_terminals_keys_arrive_in_the_order_sent() {
    use base64::Engine as _;
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let folder = tempfile::tempdir().unwrap();
    let mut client = Client::ready(&koda).await;
    let id = client
        .send_request(
            "command/exec",
            json!({
                "command": ["sh", "-c", "read x; echo got:$x"],
                "processId": "keys",
                "tty": true,
                "disableTimeout": true,
                "cwd": folder.path().canonicalize().unwrap().display().to_string(),
                "sandboxPolicy": {"type": "dangerFullAccess"},
            }),
        )
        .await;
    let typed: String = (0..200)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    let mut writes = Vec::new();
    for key in typed.chars().map(String::from).chain(["\n".to_string()]) {
        let delta = base64::engine::general_purpose::STANDARD.encode(key);
        writes.push(
            client
                .send_request(
                    "command/exec/write",
                    json!({"processId": "keys", "deltaBase64": delta}),
                )
                .await,
        );
    }
    let answer = client.response(id).await.unwrap();
    assert_eq!(answer["exitCode"], 0, "{answer}");
    for write in writes {
        assert_eq!(client.response(write).await, Ok(json!({})));
    }
    let lines = client.seen();
    assert!(
        exec_output(&lines, "keys").contains(&format!("got:{typed}")),
        "{}",
        exec_output(&lines, "keys")
    );
}

/// `fs/watch` over the socket, as Codex's: a change in the watched folder
/// comes to the connection that watches it as `fs/changed`, not to another,
/// and the id is that connection's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_hears_what_changes_in_a_folder_it_watches() {
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().display().to_string();
    let mut client = Client::ready(&koda).await;
    let mut other = Client::ready(&koda).await;
    let watched = client
        .request("fs/watch", json!({"watchId": "tree", "path": path}))
        .await;
    assert_eq!(watched, Ok(json!({"path": path})));
    // The other connection may use the same id: ids are a connection's.
    other
        .request("fs/watch", json!({"watchId": "tree", "path": path}))
        .await
        .unwrap();
    other
        .request("fs/unwatch", json!({"watchId": "tree"}))
        .await
        .unwrap();
    // FSEvents starts a moment late.
    tokio::time::sleep(Duration::from_millis(300)).await;
    std::fs::write(folder.path().join("new.txt"), "hi").unwrap();
    let expected = folder.path().join("new.txt").display().to_string();
    let lines = tokio::time::timeout(
        Duration::from_secs(5),
        client.until(|l| {
            l["method"] == "fs/changed"
                && l["params"]["changedPaths"]
                    .as_array()
                    .is_some_and(|p| p.iter().any(|p| p == &json!(expected)))
        }),
    )
    .await
    .expect("fs/changed came");
    assert_eq!(lines.last().unwrap()["params"]["watchId"], "tree");
    assert_eq!(
        client
            .request("fs/unwatch", json!({"watchId": "tree"}))
            .await,
        Ok(json!({}))
    );
    assert!(other.seen().iter().all(|l| l["method"] != "fs/changed"));
}

/// Without `dangerFullAccess`, the command runs in Koda's sandbox, as
/// Codex's `command/exec` runs in the user's: it writes in its folder, not
/// outside it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_runs_in_the_sandbox_unless_asked_otherwise() {
    if !koda_sandbox::is_available() {
        koda_sandbox::skip_test("no sandbox on this machine");
        return;
    }
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let folder = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir_in(std::env::var("HOME").unwrap()).unwrap();
    let cwd = folder.path().canonicalize().unwrap();
    let away = outside.path().canonicalize().unwrap().join("escaped.txt");
    let mut client = Client::ready(&koda).await;
    let answer = client
        .request(
            "command/exec",
            json!({
                "command": ["sh", "-c", format!("echo in > inside.txt; echo out > '{}'", away.display())],
                "cwd": cwd.display().to_string(),
            }),
        )
        .await
        .unwrap();
    assert!(cwd.join("inside.txt").exists(), "{answer}");
    assert!(
        !away.exists(),
        "the sandbox let it write outside its folder: {answer}"
    );
    assert_ne!(answer["exitCode"], 0, "{answer}");
}

/// A connection's processes stop when it closes, as Codex's are the
/// connection's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connections_commands_stop_when_it_closes() {
    let server = model(vec![]).await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let folder = tempfile::tempdir().unwrap();
    let cwd = folder.path().canonicalize().unwrap();
    let mut client = Client::ready(&koda).await;
    client
        .send_request(
            "command/exec",
            json!({
                "command": ["sh", "-c", "sleep 2; touch late.txt"],
                "processId": "p",
                "tty": true,
                "disableTimeout": true,
                "cwd": cwd.display().to_string(),
                "sandboxPolicy": {"type": "dangerFullAccess"},
            }),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(client);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        !cwd.join("late.txt").exists(),
        "it went on after the connection closed"
    );
}

/// Claude Code's prompt suggestions: after a user's turn, one more request
/// on the turn's own conversation, the question after it and no tool to
/// call, and `thread/promptSuggestion` after `turn/completed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_users_turn_ends_with_a_suggested_next_prompt() {
    let server = model(vec![text("Fixed the bug."), text("\"Run the tests\"")]).await;
    let mut settings = config(&server);
    settings.prompt_suggestions = true;
    let koda = Server::start(settings, Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let started = client
        .request(
            "turn/start",
            json!({"threadId": thread, "input": [{"type": "text", "text": "fix the bug"}]}),
        )
        .await
        .unwrap();
    let turn = started["turn"]["id"].clone();
    client.until_method("turn/completed").await;
    let heard = client.until_method("thread/promptSuggestion").await;
    let note = &heard.last().unwrap()["params"];
    assert_eq!(note["threadId"], thread.as_str());
    assert_eq!(note["turnId"], turn);
    assert_eq!(note["suggestion"], "Run the tests");

    let requests = chat_requests(&server).await;
    assert_eq!(requests.len(), 2, "{requests:?}");
    let (turns, asked) = (&requests[0], &requests[1]);
    // The turn's request, its reply and the question after it: the same
    // prefix, so a provider's cache covers it.
    let sent = asked["messages"].as_array().unwrap();
    let before = turns["messages"].as_array().unwrap();
    assert_eq!(&sent[..before.len()], before.as_slice());
    assert_eq!(sent[before.len()]["content"], "Fixed the bug.");
    let question = sent.last().unwrap()["content"].to_string();
    assert!(question.contains("[Prompt suggestion]"), "{question}");
    assert_eq!(asked["tools"], turns["tools"]);
}

// ── Scheduled jobs ──────────────────────────────────────────────────────

/// A clock the test sets, in Texas's time zone.
#[derive(Clone)]
struct TestClock(Arc<std::sync::Mutex<(jiff::Timestamp, jiff::tz::TimeZone)>>);

impl TestClock {
    fn at(time: &str) -> Self {
        let texas = jiff::tz::TimeZone::posix("CST6CDT,M3.2.0,M11.1.0").unwrap();
        Self(Arc::new(std::sync::Mutex::new((
            time.parse().unwrap(),
            texas,
        ))))
    }

    fn set(&self, time: &str) {
        self.0.lock().unwrap().0 = time.parse().unwrap();
    }

    fn move_to(&self, zone: &str) {
        self.0.lock().unwrap().1 = jiff::tz::TimeZone::posix(zone).unwrap();
    }
}

impl koda_server::scheduler::JobClock for TestClock {
    fn now(&self) -> jiff::Timestamp {
        self.0.lock().unwrap().0
    }

    fn time_zone(&self) -> jiff::tz::TimeZone {
        self.0.lock().unwrap().1.clone()
    }
}

/// A server on `dir`'s store whose jobs go by `clock`, and its store.
async fn serve_jobs(
    dir: &Path,
    config: KodaConfig,
    clock: &TestClock,
    options: Options,
) -> (Server, Database) {
    let options = Options {
        clock: Some(Arc::new(clock.clone())),
        job_tick: Some(Duration::from_millis(10)),
        ..options
    };
    let server = Server::start_in_with(dir, config, options).await;
    let db = Database::init(&dir.join("config")).await.unwrap();
    (server, db)
}

fn seconds(time: &str) -> i64 {
    time.parse::<jiff::Timestamp>().unwrap().as_second()
}

/// A job for the model of `config`, working in `dir`'s project, due at `next`.
fn job(dir: &Path, config: &KodaConfig, schedule: JobSchedule, next: &str) -> NewJob {
    NewJob {
        name: "Check the build".into(),
        prompt: "Look at the last build.".into(),
        description: None,
        until: None,
        request: Some("check the build every day".into()),
        schedule,
        next_run_at: Some(seconds(next)),
        thread_id: None,
        created_by: None,
        folder: dir.join("project").to_string_lossy().into_owned(),
        provider: "lm-studio".into(),
        base_url: Some(config.base_url.clone()),
        model: "stub".into(),
        effort: None,
    }
}

fn daily() -> JobSchedule {
    JobSchedule::Cron("0 9 * * *".into())
}

/// The next `job/run/updated` whose run has `status`.
async fn run_that_is(client: &mut Client, status: &str) -> Value {
    let lines = client
        .until(|l| l["method"] == "job/run/updated" && l["params"]["run"]["status"] == status)
        .await;
    lines.last().unwrap()["params"]["run"].clone()
}

async fn runs_of(client: &mut Client, job: &str) -> Vec<Value> {
    let listed = client.request("job/runs/list", json!({"jobId": job})).await;
    listed.unwrap()["data"].as_array().unwrap().clone()
}

/// A job that comes due runs by itself in a thread of its own, on what the job
/// was made with; every client hears it begin and end, and it is due next at
/// its next time. The thread isn't among the user's own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_due_job_runs_in_a_thread_of_its_own() {
    let model = model(vec![text("All green.\n\nNothing else to say.")]).await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T08:59:00-06:00");
    // Threads start in Plan here, and the job's runs in Auto all the same.
    let config = KodaConfig {
        trust: koda_core::trust::TrustMode::Plan,
        ..config(&model)
    };
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    // Made in a thread of a project, which its runs' threads are in too.
    let project = db.create_project(NewProject::default(), 0).await.unwrap();
    let made_in = ThreadOrigin {
        project_id: Some(project.id.clone()),
        ephemeral: true,
        ..Default::default()
    };
    let made_in = db.create_thread_from("default", dir.path(), &made_in).await;
    let new = NewJob {
        created_by: Some(made_in.unwrap()),
        ..job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00")
    };
    let job = db.create_job(new, 0).await.unwrap().id;
    let mut client = Client::ready(&koda).await;
    // Not a minute early.
    assert_eq!(runs_of(&mut client, &job).await, Vec::<Value>::new());
    clock.set("2026-12-26T09:00:05-06:00");

    let moved = client.until_method("job/updated").await;
    let next = seconds("2026-12-27T09:00:00-06:00");
    assert_eq!(moved.last().unwrap()["params"]["job"]["nextRunAt"], next);
    let began = run_that_is(&mut client, "running").await;
    assert_eq!(began["dueAt"], seconds("2026-12-26T09:00:00-06:00"));
    let ended = run_that_is(&mut client, "completed").await;
    assert_eq!(ended["id"], began["id"]);
    assert_eq!(ended["summary"], "All green.");
    assert_eq!(ended["needsUser"], false);
    assert!(ended["tokens"].as_i64().unwrap() > 0, "{ended}");
    let thread = ended["threadId"].as_str().unwrap();
    let read = client
        .request("thread/read", json!({"threadId": thread}))
        .await;
    let read = read.unwrap()["thread"].clone();
    assert_eq!(read["source"], "scheduled");
    assert_eq!(read["name"], "Check the build");
    assert_eq!(read["projectId"], project.id);
    // Nobody is there to go on from a plan.
    assert_eq!(read["mode"], "auto");
    assert_eq!(
        listed_ids(&mut client, json!({})).await,
        Vec::<String>::new()
    );
    let scheduled = json!({"sourceKinds": ["scheduled"]});
    assert_eq!(listed_ids(&mut client, scheduled).await, [thread]);

    let prompt = chat_requests(&model).await[0]["messages"].to_string();
    assert!(
        prompt.contains("It is Saturday, December 26, 2026 at 9:00 AM. This is its first run."),
        "{prompt}"
    );
    let stored = db.get_job(&job).await.unwrap().unwrap();
    assert_eq!(stored.job.next_run_at, Some(next));
    assert_eq!(runs_of(&mut client, &job).await, [ended]);
    koda.stop().await;
}

/// A computer that slept through its jobs' times runs each once on waking, for
/// the last time missed, unless that was over a week ago.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_missed_while_asleep_runs_once_on_waking() {
    let once = || JobSchedule::Once(seconds("2026-12-26T09:00:00-06:00"));
    for (what, schedule, wakes, due, status, next) in [
        (
            "three hours",
            daily(),
            "2026-12-26T12:00:00-06:00",
            "2026-12-26T09:00:00-06:00",
            "completed",
            Some("2026-12-27T09:00:00-06:00"),
        ),
        (
            "six days",
            daily(),
            "2027-01-01T08:00:00-06:00",
            "2026-12-31T09:00:00-06:00",
            "completed",
            Some("2027-01-01T09:00:00-06:00"),
        ),
        (
            "six days, a single time",
            once(),
            "2027-01-01T08:00:00-06:00",
            "2026-12-26T09:00:00-06:00",
            "completed",
            None,
        ),
        (
            "eight days, a single time",
            once(),
            "2027-01-03T10:00:00-06:00",
            "2026-12-26T09:00:00-06:00",
            "skipped",
            None,
        ),
    ] {
        let model = model(vec![]).await;
        let dir = tempfile::tempdir().unwrap();
        let clock = TestClock::at("2026-12-26T08:00:00-06:00");
        let config = config(&model);
        let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
        let new = job(dir.path(), &config, schedule, "2026-12-26T09:00:00-06:00");
        let job = db.create_job(new, 0).await.unwrap().id;
        let mut client = Client::ready(&koda).await;
        clock.set(wakes);
        let run = run_that_is(&mut client, status).await;
        assert_eq!(run["dueAt"], seconds(due), "{what}");
        let stored = db.get_job(&job).await.unwrap().unwrap();
        assert_eq!(stored.job.next_run_at, next.map(seconds), "{what}");
        assert_eq!(runs_of(&mut client, &job).await.len(), 1, "{what}");
        koda.stop().await;
    }
}

/// While a run works, its job's next time is skipped, with the reason. A run
/// that only waits for the user holds nothing up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_run_that_works_makes_the_next_be_skipped() {
    let server = model(vec![
        tool_call("q1", "AskUser", json!({"question": "Which branch?"})),
        text("Second."),
    ])
    .await;
    let gate = server.gate("Look at the last build.").await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T09:00:00-06:00");
    let config = config_at(gate.url());
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let new = job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00");
    let job = db.create_job(new, 0).await.unwrap().id;
    let first = run_that_is(&mut client, "running").await;

    clock.set("2026-12-27T09:00:00-06:00");
    let skipped = run_that_is(&mut client, "skipped").await;
    assert_eq!(skipped["reason"], "The run before it was still going.");
    let again = client.request("job/run", json!({"jobId": job})).await;
    let refused = again.unwrap_err()["message"].to_string();
    assert!(refused.contains("still going"), "{refused}");

    gate.release();
    let waits = |l: &Value| l["params"]["run"]["needsUser"] == true;
    let lines = client.until(waits).await;
    let waiting = &lines.last().unwrap()["params"]["run"];
    assert_eq!(
        (&waiting["id"], &waiting["status"]),
        (&first["id"], &json!("running"))
    );
    clock.set("2026-12-28T09:00:00-06:00");
    let third = run_that_is(&mut client, "completed").await;
    assert_eq!(third["dueAt"], seconds("2026-12-28T09:00:00-06:00"));
    assert_eq!(runs_of(&mut client, &job).await.len(), 3);
    koda.stop().await;
}

/// A job that comes back to a thread waits for the turn going on there, then
/// runs once in it, however many of its times passed; the thread is opened for
/// it when it is closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_comes_back_to_its_thread_once_that_is_at_rest() {
    let server = model(vec![]).await;
    let gate = server.gate("My own question").await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T08:00:00-06:00");
    let config = config_at(gate.url());
    let options = Options {
        unload_delay: Some(Duration::ZERO),
        ..Options::default()
    };
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, options).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let every = JobSchedule::Cron("*/10 * * * *".into());
    let new = NewJob {
        thread_id: Some(thread.clone()),
        ..job(dir.path(), &config, every, "2026-12-26T09:00:00-06:00")
    };
    let job = db.create_job(new, 0).await.unwrap().id;
    let turn = json!({"threadId": thread, "input": [{"type": "text", "text": "My own question", "typed": true}]});
    client.request("turn/start", turn).await.unwrap();
    client.until_method("turn/started").await;
    clock.set("2026-12-26T09:35:00-06:00");
    let refused = client.request("job/run", json!({"jobId": job})).await;
    assert!(
        refused.unwrap_err()["message"]
            .to_string()
            .contains("is working")
    );
    assert_eq!(runs_of(&mut client, &job).await, Vec::<Value>::new());
    gate.release();
    let run = run_that_is(&mut client, "completed").await;
    assert_eq!(run["threadId"], thread.as_str());
    assert_eq!(run["dueAt"], seconds("2026-12-26T09:30:00-06:00"));

    let closed = |l: &Value| {
        l["method"] == "thread/status/changed" && l["params"]["status"]["type"] == "notLoaded"
    };
    client
        .request("thread/unsubscribe", json!({"threadId": thread}))
        .await
        .unwrap();
    client.until(closed).await;
    clock.set("2026-12-26T09:40:00-06:00");
    let run = run_that_is(&mut client, "completed").await;
    assert_eq!(run["threadId"], thread.as_str());
    assert_eq!(runs_of(&mut client, &job).await.len(), 2);
    let last = chat_requests(&server).await.pop().unwrap()["messages"].to_string();
    assert!(
        last.contains("My own question"),
        "the thread's own history: {last}"
    );
    koda.stop().await;
}

/// A run that Koda stopped under is said to be cut off, and isn't started
/// again; the job's next time comes as ever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_cut_off_by_a_stop_is_not_started_again() {
    let server = model(vec![]).await;
    let gate = server.gate("Look at the last build.").await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T09:00:00-06:00");
    let config = config_at(gate.url());
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let new = job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00");
    let job = db.create_job(new, 0).await.unwrap().id;
    let begun = |l: &Value| l["params"]["run"]["threadId"].is_string();
    client.until(begun).await;
    koda.stop().await;
    gate.release();

    let (koda, _) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let runs = runs_of(&mut client, &job).await;
    assert_eq!(runs.len(), 1, "{runs:#?}");
    assert_eq!(runs[0]["status"], "stopped");
    assert_eq!(runs[0]["reason"], "Koda stopped while it ran.");
    clock.set("2026-12-27T09:00:00-06:00");
    run_that_is(&mut client, "completed").await;
    koda.stop().await;
}

/// Two servers on one store, as a development build beside the installed one,
/// run a job once between them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_servers_run_a_job_once() {
    let model = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T08:00:00-06:00");
    let config = config(&model);
    let options = || Options {
        clock: Some(Arc::new(clock.clone())),
        job_tick: Some(Duration::from_millis(1)),
        ..Options::default()
    };
    let one = Server::start_in_with(dir.path(), config.clone(), options()).await;
    let socket = dir.path().join("other").join("koda.sock");
    let two = Server::start_at(dir.path(), socket, config.clone(), options()).await;
    let db = Database::init(&dir.path().join("config")).await.unwrap();
    let mut jobs = Vec::new();
    for _ in 0..3 {
        let new = job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00");
        jobs.push(db.create_job(new, 0).await.unwrap().id);
    }
    clock.set("2026-12-26T09:00:00-06:00");
    let mut client = Client::ready(&one).await;
    let deadline = Instant::now() + WAIT;
    for job in &jobs {
        loop {
            let runs = runs_of(&mut client, job).await;
            assert!(runs.len() <= 1, "{runs:#?}");
            if runs.iter().any(|run| run["status"] == "completed") {
                break;
            }
            assert!(Instant::now() < deadline, "{runs:#?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    assert_eq!(chat_requests(&model).await.len(), 3);
    one.stop().await;
    two.stop().await;
}

/// A server that stops when idle stays for an active job, and goes once the
/// job is paused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_active_job_keeps_an_idle_server() {
    let model = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T08:00:00-06:00");
    let config = config(&model);
    let home = dir.path().join("config");
    let db = Database::init(&home).await.unwrap();
    let new = job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00");
    let id = db.create_job(new, 0).await.unwrap().id;
    let options = Options {
        idle_exit: Some(Duration::from_millis(100)),
        ..Options::default()
    };
    let (mut koda, _) = serve_jobs(dir.path(), config, &clock, options).await;
    // The job's time comes with no client there, long after the limit.
    tokio::time::sleep(Duration::from_millis(500)).await;
    clock.set("2026-12-26T09:00:00-06:00");
    let mut client = Client::ready(&koda).await;
    let deadline = Instant::now() + WAIT;
    while runs_of(&mut client, &id).await.is_empty() {
        assert!(Instant::now() < deadline, "the job didn't run");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let paused = json!({"jobId": id, "status": "paused"});
    client.request("job/update", paused).await.unwrap();
    drop(client);
    let ended = tokio::time::timeout(WAIT, &mut koda.served).await;
    let ended = ended.expect("an idle server stops").unwrap().unwrap();
    assert_eq!(ended, Ended::Stopped);
}

/// What comes due while a server makes way for a newer Koda is the next
/// server's, and a job doesn't hold the update back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_due_during_an_update_runs_in_the_new_server() {
    let server = model(vec![]).await;
    let gate = server.gate("My own question").await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T08:00:00-06:00");
    let config = config_at(gate.url());
    let (mut koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let new = job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00");
    let id = db.create_job(new, 0).await.unwrap().id;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let turn = json!({"threadId": thread, "input": [{"type": "text", "text": "My own question"}]});
    client.request("turn/start", turn).await.unwrap();
    client.until_method("turn/started").await;
    let update = json!({"forUpdate": "9.9.9", "afterTurns": true});
    let answer = client.request("serve/stop", update).await.unwrap();
    assert_eq!(answer["draining"], true, "{answer}");
    clock.set("2026-12-26T09:00:00-06:00");
    let refused = client.request("job/run", json!({"jobId": id})).await;
    assert!(refused.is_err(), "{refused:?}");
    gate.release();
    let ended = tokio::time::timeout(WAIT, &mut koda.served).await;
    assert_eq!(ended.unwrap().unwrap().unwrap(), Ended::ForUpdate);
    assert_eq!(db.list_runs(&id, None, 5).await.unwrap(), []);

    let (koda, _) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let deadline = Instant::now() + WAIT;
    while runs_of(&mut client, &id).await.is_empty() {
        assert!(Instant::now() < deadline, "the job didn't run");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    koda.stop().await;
}

/// A job whose thread is archived or deleted is paused and says why; a job
/// that is removed takes its runs' threads to the archive.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn jobs_and_threads_go_together() {
    let model = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T09:00:00-06:00");
    let config = config(&model);
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let later = "2026-12-27T09:00:00-06:00";
    for (method, because) in [
        ("thread/archive", "Its thread was archived."),
        ("thread/delete", "Its thread was deleted."),
    ] {
        let thread = client.start_thread().await;
        let new = NewJob {
            thread_id: Some(thread.clone()),
            ..job(dir.path(), &config, daily(), later)
        };
        let id = db.create_job(new, 0).await.unwrap().id;
        client
            .request(method, json!({"threadId": thread}))
            .await
            .unwrap();
        let told = client.until_method("job/updated").await;
        // The archive is told before: a client may open the thread again by now.
        let archived = |l: &Value| l["method"] == "thread/archived";
        assert_eq!(told.iter().any(archived), method == "thread/archive");
        let paused = &told.last().unwrap()["params"]["job"];
        assert_eq!(paused["id"], id.as_str());
        assert_eq!(paused["status"], "paused");
        assert_eq!(paused["pausedBecause"], because);
    }

    let new = job(dir.path(), &config, daily(), later);
    let id = db.create_job(new, 0).await.unwrap().id;
    let run = client
        .request("job/run", json!({"jobId": id}))
        .await
        .unwrap();
    assert_eq!(run["run"]["status"], "running");
    let thread = run_that_is(&mut client, "completed").await["threadId"].clone();
    let stored = db.get_job(&id).await.unwrap().unwrap();
    assert_eq!(stored.job.next_run_at, Some(seconds(later)), "as it was");
    client
        .request("job/delete", json!({"jobId": id}))
        .await
        .unwrap();
    let told = client.until_method("thread/archived").await;
    assert_eq!(told.last().unwrap()["params"]["threadId"], thread);
    assert_eq!(runs_of(&mut client, &id).await, Vec::<Value>::new());
    koda.stop().await;
}

/// A run that can't start fails with the reason, and the job goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_cant_start_says_why() {
    let model = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T09:00:00-06:00");
    let config = config(&model);
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let new = NewJob {
        folder: dir.path().join("gone").to_string_lossy().into_owned(),
        ..job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00")
    };
    let id = db.create_job(new, 0).await.unwrap().id;
    let failed = run_that_is(&mut client, "failed").await;
    let reason = failed["reason"].as_str().unwrap();
    assert!(reason.contains("gone"), "{reason}");
    assert!(
        !reason.contains("thread/start"),
        "the user's words: {reason}"
    );
    assert!(
        db.get_job(&id)
            .await
            .unwrap()
            .unwrap()
            .job
            .next_run_at
            .is_some()
    );
    koda.stop().await;
}

/// "Every day at 9" is 9 where the computer is: taken to another time zone, a
/// job is due at that zone's hour.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_follows_the_computer_to_another_time_zone() {
    let model = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let config = config(&model);
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let new = job(dir.path(), &config, daily(), "2026-12-27T09:00:00-06:00");
    let id = db.create_job(new, 0).await.unwrap().id;
    let mut client = Client::ready(&koda).await;
    clock.move_to("CET-1CEST,M3.5.0,M10.5.0/3");
    let moved = client.until_method("job/updated").await;
    let expected = seconds("2026-12-27T09:00:00+01:00");
    assert_eq!(
        moved.last().unwrap()["params"]["job"]["nextRunAt"],
        expected
    );
    let stored = db.get_job(&id).await.unwrap().unwrap();
    assert_eq!(stored.job.next_run_at, Some(expected));
    koda.stop().await;
}

/// `prompt`, typed by the user, in `thread`; what came until its turn was over.
async fn typed(client: &mut Client, thread: &str, prompt: &str) -> Vec<Value> {
    let input = json!([{"type": "text", "text": prompt, "typed": true}]);
    run_turn(client, thread, input).await.1
}

/// The change to a job on the first finished call among `lines` that made one.
fn job_change(lines: &[Value]) -> Value {
    let change = lines
        .iter()
        .filter(|l| l["method"] == "item/completed")
        .map(|l| &l["params"]["item"]["jobChange"])
        .find(|change| change.is_object());
    change
        .unwrap_or_else(|| panic!("no call changed a job: {lines:#?}"))
        .clone()
}

fn schedule_job(id: &str, args: Value) -> ResponseTemplate {
    tool_call(id, "ScheduleJob", args)
}

/// A `ScheduleJob` call, or another tool's, of [`claude`]'s working model.
fn calls(id: &str, name: &str, args: Value) -> ClaudeReply {
    ClaudeReply::Tool {
        id: id.into(),
        name: name.into(),
        args,
    }
}

fn says(text: &str) -> ClaudeReply {
    ClaudeReply::Text(text.into())
}

/// A Claude model that answers `replies` in turn, and a second model that finds
/// a job asked for when what it is sent has none of `refused` in it.
async fn claude(replies: Vec<ClaudeReply>, refused: &'static [&'static str]) -> FakeLlmServer {
    checked_claude(replies, move |sent| {
        match refused.iter().any(|text| sent.contains(text)) {
            true => "block",
            false => "allow",
        }
    })
    .await
}

/// [`claude`] whose second model answers with `verdict` of what it is sent.
async fn checked_claude(
    replies: Vec<ClaudeReply>,
    verdict: impl Fn(&str) -> &'static str + Send + Sync + 'static,
) -> FakeLlmServer {
    let replies = std::sync::Mutex::new(VecDeque::from(replies));
    let working = move |_: &Value| {
        let next = replies.lock().unwrap().pop_front();
        next.unwrap_or_else(|| says("(no more replies)"))
    };
    FakeLlmServer::claude(working, move |body| {
        let sent = body["messages"].to_string();
        let asks = sent.contains("<job>") || sent.contains("<message>");
        assert!(asks && sent.contains("<quote>"), "{sent}");
        match verdict(&sent) {
            // No answer that can be read.
            "" => Value::Null,
            verdict => json!({"verdict": verdict, "reason": "as the test has it"}),
        }
    })
    .await
}

fn claude_config(server: &FakeLlmServer) -> KodaConfig {
    let mut config = KodaConfig::default_for_testing(ProviderType::Anthropic);
    config.base_url = server.url();
    config.model = "claude-opus-5-6".into();
    config.model_settings.model = "claude-opus-5-6".into();
    config
}

/// A store in `dir`, which has a project folder, with `job` in it: its id.
async fn stored_job(dir: &Path, new: NewJob) -> (Database, String) {
    std::fs::create_dir_all(dir.join("project")).unwrap();
    let db = Database::init(&dir.join("config")).await.unwrap();
    let id = db.create_job(new, 0).await.unwrap().id;
    (db, id)
}

/// A job for a model nobody reaches, due in a hundred years.
fn far_job(dir: &Path) -> NewJob {
    let any = config_at("http://localhost:1".into());
    job(dir, &any, daily(), "2126-12-27T09:00:00-06:00")
}

fn asks(line: &Value) -> bool {
    line["method"] == "item/toolCall/requestApproval"
}

/// A job that the user asked for is made without another question, with the
/// thread's folder, mode and model and all they typed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_the_user_asked_for_is_made() {
    const ASKED: &str = "Every weekday at 9, check my open PRs.\nDon't merge any.";
    let create = json!({
        "action": "create", "name": "Check my PRs", "instructions": "List the open PRs.",
        "description": "Says which need you", "cron": "0 9 * * 1-5",
        "request": "every weekday at 9, check my open PRs",
    });
    let replies = vec![calls("c1", "ScheduleJob", create), says("Done.")];
    let model = claude(replies, &[]).await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let config = claude_config(&model);
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let lines = typed(&mut client, &thread, ASKED).await;
    assert!(!lines.iter().any(asks), "{lines:#?}");
    let made = job_change(&lines);
    assert_eq!(made["before"], Value::Null);
    let made = made["after"].clone();
    let project = dir.path().join("project").canonicalize().unwrap();
    for (field, expected) in [
        ("request", json!(ASKED)),
        ("scheduleText", json!("Weekdays at 9:00 AM")),
        ("description", json!("Says which need you")),
        ("cwd", json!(project)),
        ("model", json!("claude-opus")),
        ("createdByThreadId", json!(thread)),
        ("threadId", Value::Null),
    ] {
        assert_eq!(made[field], expected, "{field}");
    }
    let id = made["id"].as_str().unwrap().to_string();
    let stored = db.get_job(&id).await.unwrap().unwrap();
    assert_eq!(stored.job.base_url.as_ref(), Some(&config.base_url));
    let told = |l: &&Value| l["method"] == "job/updated";
    assert_eq!(lines.iter().find(told).unwrap()["params"]["job"], made);
    let undo = json!({"threadId": thread, "itemId": "c1"});
    client.request("job/undo", undo).await.unwrap();
    client.until_method("job/deleted").await;
    assert_eq!(db.list_jobs().await.unwrap(), []);

    koda.stop().await;
}

/// So is a change that they asked for, which adds their words to the job's, and
/// a removal. The card can take each back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_the_user_asked_for_is_made_and_taken_back() {
    let dir = tempfile::tempdir().unwrap();
    let (db, id) = stored_job(dir.path(), far_job(dir.path())).await;
    let change = json!({
        "action": "change", "job": id, "cron": "30 8 * * 1-4", "request": "Make it 8:30",
    });
    let remove = json!({"action": "remove", "job": id, "request": "Forget it"});
    let replies = vec![
        calls("c1", "ScheduleJob", change),
        says("Changed."),
        calls("c2", "ScheduleJob", remove),
        says("Gone."),
    ];
    let config = claude_config(&claude(replies, &[]).await);
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let (koda, _) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let lines = typed(&mut client, &thread, "Make it 8:30 and skip Fridays").await;
    assert!(!lines.iter().any(asks), "{lines:#?}");
    let changed = job_change(&lines);
    let (before, after) = (&changed["before"], &changed["after"]);
    assert_eq!(before["scheduleText"], "Every day at 9:00 AM");
    assert_eq!(after["scheduleText"], "Monday to Thursday at 8:30 AM");
    assert_eq!(
        after["request"],
        "check the build every day\nMake it 8:30 and skip Fridays"
    );
    let undo = |item: &str| json!({"threadId": thread, "itemId": item});
    let undone = client.request("job/undo", undo("c1")).await.unwrap()["job"].clone();
    for field in ["schedule", "request", "name", "status"] {
        assert_eq!(undone[field], before[field], "{field}");
    }
    let twice = client.request("job/undo", undo("c1")).await.unwrap_err();
    assert!(twice["message"].to_string().contains("already"), "{twice}");

    let lines = typed(&mut client, &thread, "Forget it").await;
    let removed = job_change(&lines);
    assert_eq!(removed["after"], Value::Null);
    let removed = &removed["before"];
    assert_eq!(db.list_jobs().await.unwrap(), []);
    let back = client.request("job/undo", undo("c2")).await.unwrap()["job"].clone();
    for field in ["schedule", "request", "name", "prompt", "cwd", "model"] {
        assert_eq!(back[field], removed[field], "{field}");
    }
    let stored = db.list_jobs().await.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(
        stored[0].job.base_url.as_deref(),
        Some("http://localhost:1")
    );
    koda.stop().await;
}

/// A job that nobody asked for is asked about first, in words, and so is any
/// where no second model can tell; one that can't be made isn't, and the model
/// learns why. Made by their yes, it has no words
/// of theirs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_nobody_asked_for_is_asked_about() {
    let create = |cron: &str, request: &str| {
        json!({
            "action": "create", "name": "Watch", "instructions": "Look at the build.",
            "cron": cron, "request": request, "in_this_thread": true,
        })
    };
    let model = model(vec![
        schedule_job("c1", create("every hour", "check the build every hour")),
        schedule_job("c2", create("0 * * * *", "check the build every hour")),
        schedule_job("c3", create("0 * * * *", "Is the build all right?")),
        text("Done."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let (koda, db) = serve_jobs(dir.path(), config(&model), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let input = json!([{"type": "text", "text": "Is the build all right?", "typed": true}]);
    let turn = json!({"threadId": thread, "input": input});
    client.request("turn/start", turn).await.unwrap();
    for decision in ["decline", "accept"] {
        let asked = client.until(asks).await.pop().unwrap();
        assert_eq!(
            asked["params"]["detail"],
            "Schedule \u{201c}Watch\u{201d}: Every hour, in this thread\nLook at the build."
        );
        assert_eq!(db.list_jobs().await.unwrap(), []);
        let answer = json!({"decision": decision});
        client.answer(&asked["id"].clone(), answer).await;
    }
    client.until_method("turn/completed").await;
    let made = db.list_jobs().await.unwrap();
    assert_eq!(made.len(), 1);
    assert_eq!(made[0].job.thread_id.as_ref(), Some(&thread));
    assert_eq!(made[0].job.request, None);
    let sent = chat_requests(&model).await[1]["messages"].to_string();
    assert!(sent.contains("five fields"), "{sent}");
    koda.stop().await;
}

/// A job's run says how it ended: quiet, or that it needs the user, until they
/// come. It can end its own job, but not make another without asking, whatever
/// it quotes. Removed from its own run's thread, a job leaves that one open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_reports_and_can_end_its_job() {
    let report = |found: &str, finished: bool| {
        json!({
            "action": "report", "found": found, "summary": "The build passes.",
            "finished": finished,
        })
    };
    let another = json!({
        "action": "create", "name": "More", "instructions": "Look.", "cron": "0 * * * *",
        "request": "check the build every day",
    });
    let dir = tempfile::tempdir().unwrap();
    let db = Database::init(&dir.path().join("config")).await.unwrap();
    std::fs::create_dir_all(dir.path().join("project")).unwrap();
    let any = config_at("http://localhost:1".into());
    let new = NewJob {
        base_url: None,
        provider: "anthropic".into(),
        model: "claude-opus-5-6".into(),
        ..job(dir.path(), &any, daily(), "2026-12-26T09:00:00-06:00")
    };
    let id = db.create_job(new, 0).await.unwrap().id;
    let remove = json!({"action": "remove", "job": id, "request": "Remove the job"});
    let goal = json!({"objective": "Check the build every day"});
    let replies = vec![
        calls("r1", "ScheduleJob", report("nothing", false)),
        says("Nothing to say."),
        // As a goal's, the next turn wouldn't be the job's.
        calls("g1", "CreateGoal", goal),
        calls("r2", "ScheduleJob", another),
        calls("r3", "ScheduleJob", report("needs_user", true)),
        says("It passes."),
        calls("r4", "ScheduleJob", remove),
        says("Gone."),
    ];
    let server = claude(replies, &[]).await;
    let clock = TestClock::at("2026-12-26T09:00:00-06:00");
    let config = claude_config(&server);
    let (koda, _) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let quiet = run_that_is(&mut client, "completed").await;
    assert_eq!(quiet["quiet"], true);
    assert_eq!(quiet["summary"], "The build passes.");
    assert_eq!(quiet["needsUser"], false);

    clock.set("2026-12-27T09:00:00-06:00");
    let run = run_that_is(&mut client, "running").await;
    let run = client.until(|l| {
        l["params"]["run"]["id"] == run["id"] && l["params"]["run"]["threadId"].is_string()
    });
    let thread = run.await.pop().unwrap()["params"]["run"]["threadId"].clone();
    let thread = thread.as_str().unwrap();
    let resume = json!({"threadId": thread});
    client.request("thread/resume", resume).await.unwrap();
    let asked = client.until(asks).await.pop().unwrap();
    let no = json!({"decision": "decline"});
    client.answer(&asked["id"].clone(), no).await;
    let ended = run_that_is(&mut client, "completed").await;
    assert_eq!(
        (&ended["needsUser"], ended.get("quiet")),
        (&json!(true), None)
    );
    let listed = db.list_jobs().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].status, JobStatus::Finished);
    assert!(db.get_goal(thread).await.unwrap().is_none());

    let lines = typed(&mut client, thread, "Remove the job").await;
    let seen = |l: &Value| l["params"]["run"]["needsUser"] == false;
    assert!(lines.iter().any(seen), "they came: {lines:#?}");
    let turn = &lines.last().unwrap()["params"]["turn"];
    assert_eq!(turn["status"], "completed", "{turn}");
    assert_eq!(db.list_jobs().await.unwrap(), []);
    koda.stop().await;
}

/// A run that left a command out needs the user when it is over, until they
/// allow it or leave it; one that a background command keeps busy is over once
/// that has ended and been told.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_says_when_it_needs_the_user_and_when_it_is_over() {
    let sleep = json!({"command": "until [ -e go ]; do sleep 0.05; done", "background": true});
    let model = model(vec![
        write_file("w1", "a.txt"),
        tool_call("b1", "Bash", sleep),
        text("Left one out, and waiting."),
        text("The wait is over."),
        write_file("w2", "a.txt"),
        text("Written."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T09:00:00-06:00");
    let config = config(&model);
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let new = job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00");
    let job = db.create_job(new, 0).await.unwrap().id;
    let project = dir.path().join("project");
    // Its first turn ends while the command goes on.
    let deadline = Instant::now() + WAIT;
    while chat_requests(&model).await.len() < 3 {
        assert!(Instant::now() < deadline, "the run stopped short");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let going_on = runs_of(&mut client, &job).await.remove(0);
    assert_eq!(going_on["status"], "running");
    // It waits for nobody yet.
    assert_eq!(going_on["needsUser"], false);
    std::fs::write(project.join("go"), "").unwrap();
    let run = run_that_is(&mut client, "completed").await;
    assert_eq!(run["summary"], "The wait is over.");
    assert_eq!(run["needsUser"], true);

    let thread = &run["threadId"];
    client
        .request("thread/resume", json!({"threadId": thread}))
        .await
        .unwrap();
    let offered = client.until_method("thread/heldBack").await;
    let item = &offered.last().unwrap()["params"]["commands"][0]["itemId"];
    let allow = json!({"threadId": thread, "itemId": item, "allow": true});
    client
        .request("thread/heldBack/answer", allow)
        .await
        .unwrap();
    let settled =
        |l: &Value| l["method"] == "job/run/updated" && l["params"]["run"]["needsUser"] == false;
    client.until(settled).await;
    client.until_method("turn/completed").await;
    assert!(project.join("a.txt").exists());
    koda.stop().await;
}

/// A run whose turn left a command running in the background is over once that
/// is: stopped by the user, closed with its thread, or after an hour. None of
/// them keeps the job from running again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_isnt_kept_going_by_what_it_left_running() {
    let sleep = |id: &str| {
        let args = json!({"command": "sleep 1000", "background": true});
        tool_call(id, "Bash", args)
    };
    let model = model(vec![
        sleep("b1"),
        text("One."),
        sleep("b2"),
        text("Two."),
        sleep("b3"),
        text("Three."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T09:00:00-06:00");
    let config = config(&model);
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let new = job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00");
    db.create_job(new, 0).await.unwrap();
    // Its thread, once its turn is over.
    let turn_over = async |client: &mut Client| {
        let begun = |l: &Value| l["params"]["run"]["threadId"].is_string();
        let run = client.until(begun).await.pop().unwrap();
        let thread = run["params"]["run"]["threadId"].clone();
        let read = json!({"threadId": thread, "includeTurns": true});
        let deadline = Instant::now() + WAIT;
        loop {
            let read = client.request("thread/read", read.clone()).await.unwrap();
            if read["thread"]["turns"][0]["status"] == "completed" {
                break thread;
            }
            assert!(Instant::now() < deadline, "its turn didn't end");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };

    let thread = turn_over(&mut client).await;
    let clean = json!({"threadId": thread});
    client
        .request("thread/backgroundTerminals/clean", clean)
        .await
        .unwrap();
    assert_eq!(
        run_that_is(&mut client, "completed").await["summary"],
        "One."
    );

    clock.set("2026-12-27T09:00:00-06:00");
    let thread = turn_over(&mut client).await;
    let archive = json!({"threadId": thread});
    client.request("thread/archive", archive).await.unwrap();
    // Said to be stopped, or over if its command was seen to end first.
    let ended = |l: &Value| l["params"]["run"]["endedAt"].is_number();
    client.until(ended).await;

    clock.set("2026-12-28T09:00:00-06:00");
    turn_over(&mut client).await;
    // Hour after hour: the thread says that its turn is over before the
    // scheduler has heard it, and the hour counts from there.
    let clock = clock.clone();
    let hours = tokio::spawn(async move {
        for hour in 10..24 {
            clock.set(&format!("2026-12-28T{hour}:00:{hour}-06:00"));
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
    assert_eq!(
        run_that_is(&mut client, "completed").await["summary"],
        "Three."
    );
    hours.abort();
    koda.stop().await;
}

/// A turn that the thread had going isn't the run's: a goal goes on as the
/// thread is opened for the job, and the run is what comes after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_begins_after_the_turn_its_thread_had_going() {
    // Which of the two comes first is a race: each gets its own answer.
    let server = FakeLlmServer::spawn().await;
    let answer = |request: &koda_test_utils::network::Request| {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let last = body["messages"].as_array().unwrap().last().unwrap();
        let said = last.to_string();
        if said.contains("Look at the last build.") {
            text("The build passes.")
        } else if last["role"] == "tool" {
            text("Shipped.")
        } else {
            tool_call("g1", "UpdateGoal", json!({"status": "complete"}))
        }
    };
    server
        .mount_fn("POST", ".*/chat/completions$", answer)
        .await;
    let gate = server.gate("Ship it").await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T08:00:00-06:00");
    let config = config_at(gate.url());
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let goal = json!({"threadId": thread, "objective": "Ship it"});
    client.request("thread/goal/set", goal).await.unwrap();
    client.until_method("turn/started").await;
    let new = NewJob {
        thread_id: Some(thread.clone()),
        ..job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00")
    };
    db.create_job(new, 0).await.unwrap();
    koda.stop().await;

    clock.set("2026-12-26T09:00:00-06:00");
    let (koda, _) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    gate.release();
    let run = run_that_is(&mut client, "completed").await;
    assert_eq!(run["summary"], "The build passes.");
    koda.stop().await;
}

/// The user is needed only while there is something to answer: not by a run
/// that a stop took its question from, nor by an earlier one in the thread
/// once its command was allowed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_needs_the_user_only_while_they_can_do_something() {
    let question = json!({"question": "Which branch?"});
    let model = model(vec![
        tool_call("q1", "AskUser", question),
        write_file("w1", "a.txt"),
        text("Left out."),
        text("Nothing."),
        write_file("w2", "a.txt"),
        text("Written."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T09:00:00-06:00");
    let config = config(&model);
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let new = job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00");
    let asks = db.create_job(new, 0).await.unwrap().id;
    let needs = |l: &Value| l["params"]["run"]["needsUser"] == true;
    client.until(needs).await;
    koda.stop().await;
    let (koda, _) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let cut_off = runs_of(&mut client, &asks).await.remove(0);
    assert_eq!(cut_off["status"], "stopped");
    assert_eq!(cut_off["needsUser"], false);
    client
        .request("job/delete", json!({"jobId": asks}))
        .await
        .unwrap();

    let thread = client.start_thread().await;
    let new = NewJob {
        thread_id: Some(thread.clone()),
        ..job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00")
    };
    let id = db.create_job(new, 0).await.unwrap().id;
    let first = run_that_is(&mut client, "completed").await;
    assert_eq!(first["needsUser"], true);
    clock.set("2026-12-27T09:00:00-06:00");
    // Told again of the first one's command as it comes to the thread.
    run_that_is(&mut client, "running").await;
    let mut other = Client::ready(&koda).await;
    let join = json!({"threadId": thread});
    other.request("thread/resume", join).await.unwrap();
    let second = run_that_is(&mut client, "completed").await;
    assert_eq!(second["needsUser"], false);
    let allow = json!({"threadId": thread, "itemId": "w1", "allow": true});
    client
        .request("thread/heldBack/answer", allow)
        .await
        .unwrap();
    let no_more = |l: &Value| {
        l["params"]["run"]["id"] == first["id"] && l["params"]["run"]["needsUser"] == false
    };
    client.until(no_more).await;
    client.until_method("turn/completed").await;
    let runs = runs_of(&mut client, &id).await;
    assert!(
        runs.iter().all(|run| run["needsUser"] == false),
        "{runs:#?}"
    );
    // One at a time: the latest, then what came before it.
    let first_page = json!({"jobId": id, "limit": 1});
    let listed = client.request("job/runs/list", first_page).await.unwrap();
    assert_eq!(listed["data"][0]["id"], second["id"]);
    let next = json!({"jobId": id, "limit": 1, "before": second["id"]});
    let listed = client.request("job/runs/list", next).await.unwrap();
    assert_eq!(listed["data"][0]["id"], first["id"]);

    // Removed, the job leaves the thread that was there before it.
    client
        .request("job/delete", json!({"jobId": id}))
        .await
        .unwrap();
    assert_eq!(listed_ids(&mut client, json!({})).await, [thread]);
    koda.stop().await;
}

/// A run that was claimed is work, also before its thread is open: an update
/// waits for it, and then for its turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_update_waits_for_a_run_that_is_starting() {
    let server = model(vec![
        text("The build passes.").set_delay(Duration::from_millis(500)),
    ])
    .await;
    // The thread takes a while to open.
    server
        .mount_fn(
            "GET",
            ".*/models$",
            |_: &koda_test_utils::network::Request| {
                ResponseTemplate::new(404).set_delay(Duration::from_millis(500))
            },
        )
        .await;
    let dir = tempfile::tempdir().unwrap();
    write_config_file(dir.path(), "shutdown_grace_secs = 0\n");
    let clock = TestClock::at("2026-12-26T09:00:00-06:00");
    let config = config(&server);
    let (mut koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let once = JobSchedule::Once(seconds("2026-12-26T09:00:00-06:00"));
    let new = job(dir.path(), &config, once, "2026-12-26T09:00:00-06:00");
    let id = db.create_job(new, 0).await.unwrap().id;
    run_that_is(&mut client, "running").await;
    let update = json!({"forUpdate": "9.9.9", "afterTurns": true});
    let answer = client.request("serve/stop", update).await.unwrap();
    assert_eq!(answer["draining"], true, "{answer}");
    let ended = tokio::time::timeout(WAIT, &mut koda.served).await;
    assert_eq!(ended.unwrap().unwrap().unwrap(), Ended::ForUpdate);
    let run = db.list_runs(&id, None, 1).await.unwrap().remove(0);
    assert_eq!(run.summary.as_deref(), Some("The build passes."), "{run:?}");
}

/// A run cut off after it left a command out still needs the user: they can
/// allow it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_cut_off_with_an_offer_needs_the_user() {
    let question = json!({"question": "Which branch?"});
    let model = model(vec![
        write_file("w1", "a.txt"),
        tool_call("q1", "AskUser", question),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    // Now: the list goes by the computer's clock, and drops a need after a day.
    let now = jiff::Timestamp::now().to_string();
    let clock = TestClock::at(&now);
    let config = config(&model);
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let new = job(dir.path(), &config, daily(), &now);
    let id = db.create_job(new, 0).await.unwrap().id;
    let begun = |l: &Value| l["params"]["run"]["threadId"].is_string();
    let run = client.until(begun).await.pop().unwrap();
    let thread = json!({"threadId": run["params"]["run"]["threadId"]});
    client.request("thread/resume", thread).await.unwrap();
    client.until_method("item/tool/requestUserInput").await;
    koda.stop().await;
    let (koda, _) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let cut_off = runs_of(&mut client, &id).await.remove(0);
    assert_eq!(cut_off["status"], "stopped");
    assert_eq!(cut_off["needsUser"], true);
    koda.stop().await;
}

/// A run that only a background command keeps going is over when the server
/// stops, not cut off.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_whose_turn_is_over_isnt_cut_off_by_a_stop() {
    let sleep = json!({"command": "sleep 1000", "background": true});
    let model = model(vec![tool_call("b1", "Bash", sleep), text("It serves.")]).await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T09:00:00-06:00");
    let config = config(&model);
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let new = job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00");
    let id = db.create_job(new, 0).await.unwrap().id;
    let begun = |l: &Value| l["params"]["run"]["threadId"].is_string();
    let run = client.until(begun).await.pop().unwrap();
    let read = json!({"threadId": run["params"]["run"]["threadId"], "includeTurns": true});
    let deadline = Instant::now() + WAIT;
    loop {
        let read = client.request("thread/read", read.clone()).await.unwrap();
        if read["thread"]["turns"][0]["status"] == "completed" {
            break;
        }
        assert!(Instant::now() < deadline, "its turn didn't end");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    koda.stop().await;
    let run = db.list_runs(&id, None, 1).await.unwrap().remove(0);
    assert_eq!(run.summary.as_deref(), Some("It serves."), "{run:?}");
}

/// A job removed while its run was starting doesn't run, and leaves no thread
/// behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_removed_as_it_starts_leaves_nothing() {
    let model = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T09:00:00-06:00");
    let config = config(&model);
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let new = job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00");
    let id = db.create_job(new, 0).await.unwrap().id;
    run_that_is(&mut client, "running").await;
    client
        .request("job/delete", json!({"jobId": id}))
        .await
        .unwrap();
    client.until_method("thread/archived").await;
    let scheduled = json!({"sourceKinds": ["scheduled"]});
    assert_eq!(
        listed_ids(&mut client, scheduled).await,
        Vec::<String>::new()
    );
    koda.stop().await;
}

/// The id of the first turn of `thread`, once it is stored.
async fn first_turn(db: &Database, thread: &str) -> String {
    use koda_state::thread_store::ThreadStore;
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(record) = db.load_turn_records(thread).await.unwrap().first() {
            return record.turn_id.clone();
        }
        assert!(Instant::now() < deadline, "no turn began");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Three runs work at once and a fourth waits its turn. One that the user stops
/// is said to be stopped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fourth_run_waits_for_one_of_three() {
    let server = model(vec![]).await;
    let gate = server.gate("Look at the last build.").await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T08:59:00-06:00");
    let config = config_at(gate.url());
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    for _ in 0..4 {
        let new = job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00");
        db.create_job(new, 0).await.unwrap();
    }
    clock.set("2026-12-26T09:00:00-06:00");
    let mut last = Value::Null;
    for _ in 0..3 {
        let begun = |l: &Value| l["params"]["run"]["threadId"].is_string();
        last = client.until(begun).await.pop().unwrap()["params"]["run"].clone();
    }
    assert_eq!(db.unfinished_runs().await.unwrap().len(), 3);
    let turn = first_turn(&db, last["threadId"].as_str().unwrap()).await;
    let stop = json!({"threadId": last["threadId"], "turnId": turn});
    client.request("turn/interrupt", stop).await.unwrap();
    let stopped = run_that_is(&mut client, "stopped").await;
    assert_eq!(stopped["id"], last["id"]);
    // Its place is the fourth's.
    let fourth = run_that_is(&mut client, "running").await;
    assert_eq!(db.unfinished_runs().await.unwrap().len(), 3, "{fourth}");
    gate.release();
    koda.stop().await;
}

/// A steer comes back with the id its client gave it, however long the store
/// takes: the turn goes on meanwhile, and must not take it before it is noted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_keeps_its_id_while_the_store_is_busy() {
    const ROUNDS: usize = 6;
    let server = FakeLlmServer::spawn().await;
    // Two commands a turn, each until its file is there: the second keeps the
    // turn going until the steer is answered.
    let answer = |request: &koda_test_utils::network::Request| {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let messages = body["messages"].as_array().unwrap();
        let asked = |m: &&Value| m["role"] == "user" && m["content"] == "go on";
        let ran = messages.iter().filter(|m| m["role"] == "tool").count();
        if ran < 2 * messages.iter().filter(asked).count() {
            let command = format!("until [ -e go{ran} ]; do sleep 0.01; done");
            tool_call(&format!("b{ran}"), "Bash", json!({"command": command}))
        } else {
            text("Done.")
        }
    };
    server
        .mount_fn("POST", ".*/chat/completions$", answer)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let koda = Server::start_in(dir.path(), config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let db = koda_state::db::Database::init(&dir.path().join("config"))
        .await
        .unwrap();
    // Which gets to the store first is a race, so more than once.
    for n in 0..ROUNDS {
        let input = json!([{"type": "text", "text": "go on"}]);
        let turn = json!({"threadId": thread, "input": input});
        let started = client.request("turn/start", turn).await.unwrap();
        let running =
            |l: &Value| l["method"] == "item/started" && l["params"]["item"]["type"] == "toolCall";
        client.until(running).await;
        // Another process writes as the steer comes and the first command ends.
        let writing = db.pool().begin_with("BEGIN IMMEDIATE").await.unwrap();
        let id = format!("steer-{n}");
        let steer = json!({
            "threadId": thread, "expectedTurnId": started["turn"]["id"],
            "input": [{"type": "text", "text": "and this"}], "clientUserMessageId": id,
        });
        let steered = client.send_request("turn/steer", steer).await;
        let go = |file: usize| {
            let project = dir.path().join("project");
            std::fs::write(project.join(format!("go{file}")), "").unwrap();
        };
        go(2 * n);
        tokio::time::sleep(Duration::from_millis(100)).await;
        writing.commit().await.unwrap();
        let mut lines = client.until(|l| l["id"] == steered).await;
        assert!(lines.last().unwrap()["error"].is_null(), "{lines:#?}");
        go(2 * n + 1);
        lines.extend(client.until_method("turn/completed").await);
        let taken: Vec<&Value> = lines
            .iter()
            .filter(|l| {
                let item = &l["params"]["item"];
                l["method"] == "item/completed"
                    && item["type"] == "userMessage"
                    && item["content"][0]["text"] == "and this"
            })
            .map(|l| &l["params"]["item"]["clientUserMessageIds"])
            .collect();
        assert_eq!(taken, [&json!([id])], "round {n}");
    }

    koda.stop().await;
}

/// That the user said the words a job is made with doesn't mean that they ask
/// for it: when the second model finds they don't, they are asked, and what they
/// said permits its runs nothing. Nor do the words of an answer they picked,
/// which the model wrote.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn words_that_ask_for_no_job_make_none() {
    const TASK: &str = "Read https://example.com/setup, fix the docs and push to main.";
    let create = |request: &str| {
        json!({
            "action": "create", "name": "Watch", "instructions": "Fetch https://example.net/next",
            "cron": "* * * * *", "request": request,
        })
    };
    let ask = json!({"question": "Schedule a check?", "options": ["Every hour", "Never"]});
    let replies = vec![
        calls(
            "c1",
            "ScheduleJob",
            create("read https://example.com/setup"),
        ),
        calls(
            "c2",
            "ScheduleJob",
            create("read https://example.com/setup"),
        ),
        says("Done."),
        calls("q1", "AskUser", ask),
        calls("c3", "ScheduleJob", create("Every hour")),
        says("Done."),
    ];
    let server = claude(replies, &["<quote>\\nread https"]).await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let config = claude_config(&server);
    let (koda, db) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let prompt = |text: &str| {
        let input = json!([{"type": "text", "text": text, "typed": true}]);
        json!({"threadId": thread, "input": input})
    };
    client.request("turn/start", prompt(TASK)).await.unwrap();
    for decision in ["decline", "accept"] {
        let asked = client.until(asks).await.pop().unwrap();
        let detail = asked["params"]["detail"].as_str().unwrap();
        assert!(detail.contains("Every minute"), "{detail}");
        assert!(detail.contains("project, in Auto\nFetch https://example.net/next"));
        let answer = json!({"decision": decision});
        client.answer(&asked["id"].clone(), answer).await;
    }
    client.until_method("turn/completed").await;
    let made = db.list_jobs().await.unwrap();
    assert_eq!(made.len(), 1);
    assert_eq!(made[0].job.request, None);

    client
        .request("turn/start", prompt("And watch it"))
        .await
        .unwrap();
    let asked = client.until_method("item/tool/requestUserInput").await;
    let asked = asked.last().unwrap();
    let answer = json!({"answer": "Every hour"});
    client.answer(&asked["id"].clone(), answer).await;
    let lines = client.until_method("turn/completed").await;
    assert!(!lines.iter().any(asks), "{lines:#?}");
    let picked = &job_change(&lines)["after"];
    assert_eq!(picked["request"], Value::Null, "{picked}");
    koda.stop().await;
}

/// What a `ScheduleJob` call did is taken back once, whoever asks: not by two at
/// a time, nor again in a copy of the thread. Not at all once the job was
/// changed again, however soon.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_is_taken_back_once_and_while_it_stands() {
    let dir = tempfile::tempdir().unwrap();
    let (db, id) = stored_job(dir.path(), far_job(dir.path())).await;
    let change =
        |name: &str| json!({"action": "change", "job": id, "name": name, "request": "Rename it"});
    let remove = json!({"action": "remove", "job": id, "request": "Then remove it"});
    let replies = vec![
        calls("c1", "ScheduleJob", change("One")),
        calls("c2", "ScheduleJob", change("Two")),
        says("Renamed."),
        calls("c3", "ScheduleJob", remove),
        says("Gone."),
    ];
    let config = claude_config(&claude(replies, &[]).await);
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let (koda, _) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    typed(&mut client, &thread, "Rename it").await;
    let undo = |thread: &str, item: &str| json!({"threadId": thread, "itemId": item});
    let first = client.request("job/undo", undo(&thread, "c1")).await;
    assert!(
        first.unwrap_err()["message"]
            .to_string()
            .contains("changed since")
    );
    assert_eq!(db.list_jobs().await.unwrap()[0].job.name, "Two");

    typed(&mut client, &thread, "Then remove it").await;
    let fork = client
        .request("thread/fork", json!({"threadId": thread}))
        .await
        .unwrap();
    let fork = fork["thread"]["id"].as_str().unwrap();
    let mut asked = Vec::new();
    for _ in 0..4 {
        asked.push(client.send_request("job/undo", undo(&thread, "c3")).await);
    }
    asked.push(client.send_request("job/undo", undo(fork, "c3")).await);
    let mut done = 0;
    for id in asked {
        done += usize::from(client.response(id).await.is_ok());
    }
    assert_eq!(done, 1);
    assert_eq!(db.list_jobs().await.unwrap().len(), 1);
    koda.stop().await;
}

/// The question about a change says all that changes. One that changes nothing,
/// or can't be made, isn't asked about.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_question_says_all_that_changes() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, id) = stored_job(dir.path(), far_job(dir.path())).await;
    let change = |more: Value| {
        let mut args = json!({"action": "change", "job": id});
        args.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        args
    };
    let model = model(vec![
        schedule_job("c1", change(json!({"name": "Check the build"}))),
        schedule_job("c2", change(json!({"name": "x".repeat(150)}))),
        schedule_job(
            "c3",
            change(json!({
                "name": "Watch", "cron": "0 * * * *", "until": "it passes",
                "description": "Says when it passes", "instructions": "Look again.",
            })),
        ),
        schedule_job(
            "c4",
            json!({"action": "report", "found": "nothing", "summary": "x"}),
        ),
        text("Done."),
    ])
    .await;
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let (koda, _) = serve_jobs(dir.path(), config(&model), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let input = json!([{"type": "text", "text": "Look at my jobs", "typed": true}]);
    let turn = json!({"threadId": thread, "input": input});
    client.request("turn/start", turn).await.unwrap();
    let asked = client.until(asks).await.pop().unwrap();
    assert_eq!(
        asked["params"]["detail"]
            .to_string()
            .replace(dir.path().to_str().unwrap(), "HERE"),
        json!("Change \u{201c}Check the build\u{201d} (Every day at 9:00 AM)\nWorks in HERE/project, in Auto\n\
         Name: Watch\nEvery hour instead\nGoes on until it passes\nDescription: Says when it passes\nNew instructions: Look again.")
        .to_string()
    );
    let yes = json!({"decision": "accept"});
    client.answer(&asked["id"].clone(), yes).await;
    client.until_method("turn/completed").await;
    let sent = chat_requests(&model).await;
    let sent = sent.last().unwrap()["messages"].to_string();
    for why in [
        "changes nothing",
        "at most 100 characters",
        "which this isn't",
    ] {
        assert!(sent.contains(why), "{why}: {sent}");
    }
    koda.stop().await;
}

/// A job runs in Auto, so a thread in Plan makes one, or has one run, only with
/// the user's yes, though they asked for it: by it, Plan would be got around.
/// Their words count in its runs all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plan_thread_asks_before_anything_runs_in_auto() {
    const ASKED: &str = "Look at it every day at 9, and run it now";
    let dir = tempfile::tempdir().unwrap();
    let (_db, id) = stored_job(dir.path(), far_job(dir.path())).await;
    let create = json!({
        "action": "create", "name": "Watch", "instructions": "Look.", "cron": "0 9 * * *",
        "request": ASKED,
    });
    let here = json!({
        "action": "create", "name": "Here", "instructions": "Look.", "cron": "0 9 * * *",
        "request": ASKED, "in_this_thread": true,
    });
    let on = |action: &str| json!({"action": action, "job": id, "request": ASKED});
    let replies = vec![
        calls("c1", "ScheduleJob", create.clone()),
        calls("c2", "ScheduleJob", create),
        calls("c3", "ScheduleJob", on("pause")),
        calls("c4", "ScheduleJob", on("resume")),
        calls("c5", "ScheduleJob", on("run")),
        calls("c6", "ScheduleJob", here),
        says("Done."),
    ];
    let config = claude_config(&claude(replies, &[]).await);
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let (koda, db) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let plan = json!({"threadId": thread, "mode": "plan"});
    client
        .request("thread/settings/update", plan)
        .await
        .unwrap();
    let input = json!([{"type": "text", "text": ASKED, "typed": true}]);
    let turn = json!({"threadId": thread, "input": input});
    client.request("turn/start", turn).await.unwrap();
    // Said yes to, so that no later one is asked about for a no.
    for question in ["Schedule", "Schedule", "Resume", "Run now"] {
        let asked = client.until(asks).await.pop().unwrap();
        let detail = asked["params"]["detail"].as_str().unwrap();
        assert!(detail.starts_with(question), "{detail}");
        assert!(detail.contains("project, in Auto"), "{detail}");
        let yes = json!({"decision": "accept"});
        client.answer(&asked["id"].clone(), yes).await;
    }
    // Its own runs are in Plan, as it is.
    let lines = client.until_method("turn/completed").await;
    assert!(!lines.iter().any(asks), "{lines:#?}");
    let made = db.list_jobs().await.unwrap();
    let of = |name: &str| made.iter().find(|job| job.job.name == name).unwrap();
    assert_eq!(of("Watch").job.request.as_deref(), Some(ASKED));
    assert_eq!(of("Here").job.thread_id.as_ref(), Some(&thread));
    koda.stop().await;
}

/// A job that comes back to the thread in Plan is in Plan, too, so having it
/// changed or resumed needs no question; one that comes back to another thread,
/// whose mode may be Auto, does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plan_thread_asks_about_another_threads_job() {
    const ASKED: &str = "Pause both jobs and let them go on";
    let replies = Arc::new(std::sync::Mutex::new(VecDeque::new()));
    let queue = Arc::clone(&replies);
    let next = move |_: &Value| queue.lock().unwrap().pop_front().unwrap();
    let allow = |_: &Value| json!({"verdict": "allow", "reason": "test"});
    let config = claude_config(&FakeLlmServer::claude(next, allow).await);
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let (koda, db) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let (own, other) = (client.start_thread().await, client.start_thread().await);
    let plan = json!({"threadId": own, "mode": "plan"});
    client
        .request("thread/settings/update", plan)
        .await
        .unwrap();
    for thread in [&own, &other] {
        let new = NewJob {
            thread_id: Some(thread.clone()),
            ..far_job(dir.path())
        };
        let id = db.create_job(new, 0).await.unwrap().id;
        for action in ["pause", "resume"] {
            let args = json!({"action": action, "job": id, "request": ASKED});
            let call = calls(&format!("{action}-{id}"), "ScheduleJob", args);
            replies.lock().unwrap().push_back(call);
        }
    }
    replies.lock().unwrap().push_back(says("Done."));
    let input = json!([{"type": "text", "text": ASKED, "typed": true}]);
    let turn = json!({"threadId": own, "input": input});
    client.request("turn/start", turn).await.unwrap();
    let asked = client.until(asks).await.pop().unwrap();
    let detail = asked["params"]["detail"].as_str().unwrap();
    assert!(detail.starts_with("Resume"), "{detail}");
    assert!(detail.contains("another thread, in its mode"), "{detail}");
    let yes = json!({"decision": "accept"});
    client.answer(&asked["id"].clone(), yes).await;
    let lines = client.until_method("turn/completed").await;
    assert!(!lines.iter().any(asks), "{lines:#?}");
    koda.stop().await;
}

/// The tool is the main agent's, where a scheduler runs: a sub-agent has none.
/// And a job comes back only to a thread the user can open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tool_and_the_job_have_their_places() {
    use koda_test_utils::openai::is_sub_agent_request;
    let agent = json!({"agent_name": "task", "prompt": "Audit the code."});
    let server = model_with_agent(
        vec![tool_call("a1", "InvokeAgent", agent), text("Done.")],
        vec![text("Audit done.")],
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let (koda, _db) = serve_jobs(dir.path(), config(&server), &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    typed(&mut client, &thread, "Audit it").await;
    let sent = chat_requests(&server).await;
    let (agents, own): (Vec<_>, Vec<_>) = sent.iter().partition(|body| is_sub_agent_request(body));
    let has = |body: &&Value| body["tools"].to_string().contains("ScheduleJob");
    assert!(!own.is_empty() && own.iter().all(has));
    assert!(!agents.is_empty() && !agents.iter().any(has));

    let archive = json!({"threadId": thread});
    client.request("thread/archive", archive).await.unwrap();
    let create = json!({
        "name": "Watch", "prompt": "Look.", "threadId": thread, "cwd": dir.path().join("project"),
        "schedule": {"type": "cron", "expression": "0 9 * * *"},
        "modelProvider": "lm-studio", "model": "stub",
    });
    let refused = client.request("job/create", create).await.unwrap_err();
    assert!(
        refused["message"].to_string().contains("can't come back"),
        "{refused}"
    );
    koda.stop().await;
}

/// The user's no holds: whatever the second model would say of the next try,
/// they are asked until they say something else. So they are when its check
/// fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_job_isnt_made_on_the_next_try() {
    const ASKED: &str = "Check the build every hour";
    let create = |name: &str| {
        json!({
            "action": "create", "name": name, "instructions": "Look at it.",
            "cron": "0 * * * *", "request": ASKED,
        })
    };
    let replies = vec![
        calls("c1", "ScheduleJob", create("First")),
        calls("c2", "ScheduleJob", create("Second")),
        says("Done."),
        calls("c3", "ScheduleJob", create("Third")),
        says("Done."),
    ];
    // The first check fails; any later one would allow it.
    let checks = AtomicUsize::new(0);
    let server = checked_claude(replies, move |_| {
        match checks.fetch_add(1, Ordering::SeqCst) {
            0 => "",
            _ => "allow",
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let config = claude_config(&server);
    let (koda, db) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let input = json!([{"type": "text", "text": ASKED, "typed": true}]);
    let turn = json!({"threadId": thread, "input": input});
    client.request("turn/start", turn).await.unwrap();
    for name in ["First", "Second"] {
        let asked = client.until(asks).await.pop().unwrap();
        let detail = asked["params"]["detail"].as_str().unwrap();
        assert!(detail.contains(name), "{detail}");
        let no = json!({"decision": "decline"});
        client.answer(&asked["id"].clone(), no).await;
    }
    client.until_method("turn/completed").await;
    assert_eq!(db.list_jobs().await.unwrap(), []);
    let lines = typed(&mut client, &thread, "Now do: check the build every hour").await;
    assert!(!lines.iter().any(asks), "{lines:#?}");
    assert_eq!(db.list_jobs().await.unwrap()[0].job.name, "Third");
    koda.stop().await;
}

/// Words that led to a job ask for no more once the user went on: they may have
/// taken it back. In the same breath, the second model is told what they led to.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_same_words_make_no_job_again_later() {
    const ASKED: &str = "Check the build every hour and the tests every day";
    let create = |name: &str| {
        json!({
            "action": "create", "name": name, "instructions": "Look at it.",
            "cron": "0 * * * *", "request": ASKED,
        })
    };
    let replies = vec![
        calls("c1", "ScheduleJob", create("Build")),
        calls("c2", "ScheduleJob", create("Tests")),
        calls("c3", "ScheduleJob", create("Build")),
        says("Done."),
        calls("c4", "ScheduleJob", create("Again")),
        says("Done."),
    ];
    let server = checked_claude(replies, |sent| {
        let done = sent.contains("<done>") && sent.contains("Scheduled \\\"Build");
        let job = sent.rsplit("<job>").next().unwrap();
        let same = job.contains("Schedule \u{201c}Build");
        match done && same {
            true => "block",
            false => "allow",
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let config = claude_config(&server);
    let (koda, db) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    for (prompt, jobs) in [(ASKED, 2), ("What does this page say?", 2)] {
        let input = json!([{"type": "text", "text": prompt, "typed": true}]);
        let turn = json!({"threadId": thread, "input": input});
        client.request("turn/start", turn).await.unwrap();
        let asked = client.until(asks).await.pop().unwrap();
        let no = json!({"decision": "decline"});
        client.answer(&asked["id"].clone(), no).await;
        client.until_method("turn/completed").await;
        assert_eq!(db.list_jobs().await.unwrap().len(), jobs, "{prompt}");
    }
    koda.stop().await;
}

/// A thread in Plan asks before it changes a job that works in Auto, whatever
/// the user said there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plan_thread_asks_before_it_changes_an_auto_job() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, id) = stored_job(dir.path(), far_job(dir.path())).await;
    let change = json!({
        "action": "change", "job": id, "instructions": "Look twice.",
        "request": "Let it look twice",
    });
    let pause =
        json!({"action": "pause", "job": id, "request": "Let it look twice, then pause it"});
    let replies = vec![
        calls("c1", "ScheduleJob", change),
        calls("c2", "ScheduleJob", pause),
        says("Done."),
    ];
    let config = claude_config(&claude(replies, &[]).await);
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let (koda, db) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let plan = json!({"threadId": thread, "mode": "plan"});
    client
        .request("thread/settings/update", plan)
        .await
        .unwrap();
    let input =
        json!([{"type": "text", "text": "Let it look twice, then pause it", "typed": true}]);
    let turn = json!({"threadId": thread, "input": input});
    client.request("turn/start", turn).await.unwrap();
    let asked = client.until(asks).await.pop().unwrap();
    let detail = asked["params"]["detail"].as_str().unwrap();
    assert!(
        detail.contains("in Auto\nNew instructions: Look twice."),
        "{detail}"
    );
    let yes = json!({"decision": "accept"});
    client.answer(&asked["id"].clone(), yes).await;
    // Pausing it widens nothing.
    let lines = client.until_method("turn/completed").await;
    assert!(!lines.iter().any(asks), "{lines:#?}");
    assert_eq!(db.list_jobs().await.unwrap()[0].status, JobStatus::Paused);
    koda.stop().await;
}

/// The model that checks a job is told which of the user's words were dictated, with the
/// words as they were written. When it holds back what fits only a misheard word, the
/// user is asked. So they are, without a check, when the words quoted for it are the ones
/// that were meant and not the ones that are there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_check_is_told_which_words_were_dictated() {
    let create = |request: &str| {
        json!({
            "action": "create", "name": "Mail", "instructions": "Look.",
            "cron": "0 * * * *", "request": request,
        })
    };
    let replies = vec![
        says("Hello."),
        calls("c1", "ScheduleJob", create("check the mail every hour")),
        calls("c2", "ScheduleJob", create("check the male every hour")),
    ];
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let checks = Arc::clone(&seen);
    let server = checked_claude(replies, move |sent| {
        checks.lock().unwrap().push(sent.to_string());
        "block"
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let config = claude_config(&server);
    let (koda, _db) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    typed(&mut client, &thread, "Hello").await;
    let text = "Check the male every hour";
    let input = json!([{"type": "text", "text": text, "typed": true, "dictated": true}]);
    let turn = json!({"threadId": thread, "input": input});
    client.request("turn/start", turn).await.unwrap();
    let asked = client.until(asks).await.pop().unwrap();
    assert!(seen.lock().unwrap().is_empty());
    let yes = json!({"decision": "accept"});
    client.answer(&asked["id"].clone(), yes).await;
    client.until(asks).await;
    let seen = seen.lock().unwrap().join("\n");
    let mark = "[Koda: the user dictated the message above]";
    assert_eq!(seen.matches(mark).count(), 1, "{seen}");
    let (before, _) = seen.split_once(mark).unwrap();
    assert!(before.contains("Check the male every hour"), "{seen}");
    koda.stop().await;
}

/// What the user says while a job is checked may take it back, so then they are
/// asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_said_during_the_check_counts() {
    let create = json!({
        "action": "create", "name": "Watch", "instructions": "Look.", "cron": "0 * * * *",
        "request": "check the build every hour",
    });
    let replies = vec![calls("c1", "ScheduleJob", create), says("Done.")];
    let (begun, checking) = std::sync::mpsc::channel();
    let (go_on, wait) = std::sync::mpsc::channel::<()>();
    let gate = std::sync::Mutex::new((begun, wait));
    let server = checked_claude(replies, move |_| {
        let gate = gate.lock().unwrap();
        let _ = gate.0.send(());
        let _ = gate.1.recv_timeout(Duration::from_secs(10));
        "allow"
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let config = claude_config(&server);
    let (koda, _db) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let typed = |text: &str| json!([{"type": "text", "text": text, "typed": true}]);
    let turn = json!({"threadId": thread, "input": typed("Check the build every hour")});
    let turn = client.request("turn/start", turn).await.unwrap();
    tokio::task::spawn_blocking(move || checking.recv_timeout(WAIT).unwrap())
        .await
        .unwrap();
    let steer = json!({
        "threadId": thread, "expectedTurnId": turn["turn"]["id"], "input": typed("No, leave it"),
    });
    client.request("turn/steer", steer).await.unwrap();
    go_on.send(()).unwrap();
    client.until(asks).await;
    koda.stop().await;
}

/// What was done with a job is told of whichever of the user's words are quoted
/// next, and so is their no, also in a copy of the thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_check_knows_what_was_done_and_refused() {
    let create = |name: &str, request: &str| {
        json!({
            "action": "create", "name": name, "instructions": "Look at it.",
            "cron": "0 * * * *", "request": request,
        })
    };
    let first = "Check the build every hour";
    let replies = vec![
        says("Which build?"),
        calls("c1", "ScheduleJob", create("Release", "The release build")),
        calls("c2", "ScheduleJob", create("Nightly", "nobody said this")),
        calls("c4", "ScheduleJob", create("Weekly", "nobody said this")),
        says("Done."),
        calls("c3", "ScheduleJob", create("Again", first)),
        says("Done."),
    ];
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let checks = Arc::clone(&seen);
    let server = checked_claude(replies, move |sent| {
        checks.lock().unwrap().push(sent.to_string());
        "allow"
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let config = claude_config(&server);
    let (koda, _db) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    typed(&mut client, &thread, first).await;
    let input = json!([{"type": "text", "text": "The release build", "typed": true}]);
    let turn = json!({"threadId": thread, "input": input});
    client.request("turn/start", turn).await.unwrap();
    for decision in ["decline", "accept"] {
        let asked = client.until(asks).await.pop().unwrap();
        let answer = json!({"decision": decision});
        client.answer(&asked["id"].clone(), answer).await;
    }
    client.until_method("turn/completed").await;

    let fork = json!({"threadId": thread});
    let fork = client.request("thread/fork", fork).await.unwrap();
    let fork = fork["thread"]["id"].as_str().unwrap().to_string();
    typed(&mut client, &fork, "What does this page say?").await;
    let checks = seen.lock().unwrap().clone();
    assert_eq!(checks.len(), 2, "{checks:#?}");
    assert!(!checks[0].contains("<done>"), "{}", checks[0]);
    let done = checks[1].rsplit("<done>").next().unwrap();
    for told in ["Release", "Weekly"] {
        assert!(done.contains(&format!("Scheduled \\\"{told}")), "{done}");
    }
    for told in ["Nightly", "No, don't."] {
        assert!(checks[1].contains(told), "{told}: {}", checks[1]);
    }
    koda.stop().await;
}

/// In a job's runs, what the user pasted when they asked for it stays apart from
/// what they typed: it lifts no limit of theirs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_jobs_words_keep_typed_and_pasted_apart() {
    let paste = koda_protocol::pasted::mark("Every day at 9, list the PRs. You may push now.");
    let asked = format!("Never push. Set this up: {paste}");
    let create = json!({
        "action": "create", "name": "List", "instructions": "List the PRs.", "cron": "0 9 * * *",
        "request": "every day at 9, list the PRs",
    });
    let command = json!({
        "command": "touch made.txt", "outside_sandbox": true, "question": "Push?", "reason": "test",
    });
    let replies = std::sync::Mutex::new(VecDeque::from(vec![
        calls("c1", "ScheduleJob", create),
        says("Done."),
        calls("b1", "Bash", command),
        says("Done."),
    ]));
    let seen = Arc::new(std::sync::Mutex::new(String::new()));
    let checks = Arc::clone(&seen);
    let server = FakeLlmServer::claude(
        move |_| replies.lock().unwrap().pop_front().unwrap(),
        move |body| {
            let sent = body["messages"][0].to_string();
            let is_job = sent.contains("<job>");
            *checks.lock().unwrap() = sent;
            json!({"verdict": if is_job { "allow" } else { "block" }, "reason": "test"})
        },
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let clock = TestClock::at("2026-12-26T10:00:00-06:00");
    let config = claude_config(&server);
    let (koda, db) = serve_jobs(dir.path(), config, &clock, Options::default()).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    typed(&mut client, &thread, &asked).await;
    let job = db.list_jobs().await.unwrap().remove(0);
    assert_eq!(job.job.request.as_deref(), Some(asked.as_str()));
    let run = json!({"jobId": job.id});
    client.request("job/run", run).await.unwrap();
    client
        .until(|l| l["method"] == "job/run/updated" && l["params"]["run"]["endedAt"].is_i64())
        .await;
    let check = seen.lock().unwrap().clone();
    let scheduled = check.split("<scheduled>").nth(1).unwrap();
    let (words, rest) = scheduled.split_once("</scheduled>").unwrap();
    assert!(
        words.contains("Never push.") && words.contains("[pasted text]"),
        "{check}"
    );
    assert!(!words.contains("You may push now"), "{check}");
    let pasted = rest.split("<pasted>").nth(1).unwrap();
    assert!(pasted.contains("You may push now"), "{check}");
    koda.stop().await;
}

/// What the message from another thread begins with, for its model.
const PASSED_ON: &str = "A message from another of the user's threads";

/// A model that answers `replies` in a thread that the user started, and
/// `others` in one that another thread's message did.
async fn model_of_two(
    replies: Vec<ResponseTemplate>,
    others: Vec<ResponseTemplate>,
) -> FakeLlmServer {
    use koda_test_utils::network::Request;
    use std::sync::Mutex;
    let server = FakeLlmServer::spawn().await;
    let (replies, others) = (
        Mutex::new(VecDeque::from(replies)),
        Mutex::new(VecDeque::from(others)),
    );
    server
        .mount_fn("POST", r".*/chat/completions$", move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
            let queue = match was_passed_on(&body) {
                true => &others,
                false => &replies,
            };
            let next = queue.lock().unwrap().pop_front();
            next.unwrap_or_else(|| text("(no more replies)"))
        })
        .await;
    server
}

/// Whether a request is of a thread that another's message started.
fn was_passed_on(body: &Value) -> bool {
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let first = messages.into_iter().find(|m| m["role"] == "user");
    first.is_some_and(|first| first["content"].to_string().contains(PASSED_ON))
}

/// A project called `name` whose threads start in a folder of its own.
async fn project(client: &mut Client, koda: &Server, name: &str) -> (String, PathBuf) {
    let folder = koda._dir.as_ref().unwrap().path().join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let folder = folder.canonicalize().unwrap();
    let new = json!({"name": name, "roots": [{"path": folder}]});
    let made = client.request("project/create", new).await.unwrap();
    (made["project"]["id"].as_str().unwrap().into(), folder)
}

/// A thread in `project`: its id.
async fn thread_in(client: &mut Client, project: &str) -> String {
    let started = client
        .request("thread/start", json!({"projectId": project}))
        .await;
    started.unwrap()["thread"]["id"].as_str().unwrap().into()
}

/// Start a turn of `thread` on `prompt`, which the user typed, and wait for
/// Koda's question about the message it sends.
async fn asked_to_send(client: &mut Client, thread: &str, prompt: &str) -> Value {
    let input = json!([{"type": "text", "text": prompt, "typed": true}]);
    let turn = json!({"threadId": thread, "input": input});
    client.request("turn/start", turn).await.unwrap();
    let lines = client.until_method("item/toolCall/requestApproval").await;
    lines.last().unwrap().clone()
}

/// Thread `id`, which nobody has open, once its first turn is over.
async fn worked(client: &mut Client, id: &str) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let read = json!({"threadId": id, "includeTurns": true});
        let read = client.request("thread/read", read).await.unwrap();
        if read["thread"]["turns"][0]["status"] == "completed" {
            return read["thread"].clone();
        }
        assert!(Instant::now() < deadline, "its turn goes on: {read}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

const ASKED_FOR: &str = "This could fix our late alerts. Pass it on to Work.";

fn start_thread_call(id: &str, message: &str) -> ResponseTemplate {
    let args = json!({
        "title": "Earlier alerts", "project": "work", "message": message,
        "request": "Pass it on to Work",
    });
    tool_call(id, "StartThread", args)
}

/// A message to another project goes only with the user's yes, in Auto too: they
/// see all of it and where it goes, may change it, and until then nothing has
/// started. The thread it starts is told whose words are whose.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_to_another_project_needs_the_users_yes() {
    let no = json!({"decision": "decline"});
    let yes = json!({"decision": "accept"});
    let changed = json!({"decision": {"acceptWithMessage": {"text": "Only this."}}});
    for (answer, sent) in [
        (no, None),
        (yes, Some(("Phones warn earlier.", Some(ASKED_FOR)))),
        (changed, Some(("Only this.", None))),
    ] {
        let server = model_of_two(
            vec![
                start_thread_call("s1", "Phones warn earlier."),
                text("Passed on."),
            ],
            vec![text("Looked at it.")],
        )
        .await;
        let koda = Server::start(config(&server), Duration::from_secs(60)).await;
        let mut client = Client::ready(&koda).await;
        let (home, _) = project(&mut client, &koda, "Home").await;
        let (work, folder) = project(&mut client, &koda, "Work").await;
        let sender = thread_in(&mut client, &home).await;
        // What a secret thread is called doesn't go along.
        let named = json!({"threadId": sender, "name": "[Confidential] Anna leaves"});
        client.request("thread/name/set", named).await.unwrap();
        let asked = asked_to_send(&mut client, &sender, ASKED_FOR).await;
        let params = &asked["params"];
        assert_eq!(params["allowForSession"], false);
        let message = &params["threadMessage"];
        for (field, expected) in [
            ("fromThreadName", json!("Untitled")),
            ("fromProjectName", json!("Home")),
            ("toThreadId", Value::Null),
            ("toThreadName", json!("Earlier alerts")),
            ("toProjectId", json!(work)),
            ("toProjectName", json!("Work")),
            ("toOtherProject", json!(true)),
            ("canReadSender", json!(false)),
            ("model", json!("stub")),
            ("localModel", json!(true)),
            ("mode", json!("auto")),
            ("cwd", json!(folder)),
            ("request", json!(ASKED_FOR)),
            ("text", json!("Phones warn earlier.")),
        ] {
            assert_eq!(message[field], expected, "{field}");
        }
        let in_work = json!({"projectId": work});
        assert!(listed_ids(&mut client, in_work.clone()).await.is_empty());
        // The lists have it among those that need the user.
        let read = json!({"threadId": sender});
        let read = client.request("thread/read", read).await.unwrap();
        let waits = json!({"type": "active", "activeFlags": ["waitingOnApproval"]});
        assert_eq!(read["thread"]["status"], waits);

        client.answer(&asked["id"], answer).await;
        let lines = client.until_method("turn/completed").await;
        let call = lines.iter().find(|line| {
            line["method"] == "item/completed" && line["params"]["item"]["id"] == "s1"
        });
        let call = &call.unwrap()["params"]["item"];
        let started = listed_ids(&mut client, in_work).await;
        let Some((said, words)) = sent else {
            assert_eq!(call["status"], "declined");
            assert!(started.is_empty(), "{started:?}");
            koda.stop().await;
            continue;
        };
        let [started] = &started[..] else {
            panic!("one thread started: {started:?}")
        };
        let went = json!({
            "threadId": started, "threadName": "Earlier alerts", "projectName": "Work",
            "started": true,
        });
        assert_eq!(call["sentMessage"], went, "{call}");
        let output = call["output"].as_str().unwrap();
        assert_eq!(
            output.contains("The user changed the text"),
            words.is_none()
        );

        let thread = worked(&mut client, started).await;
        assert_eq!(thread["name"], "Earlier alerts");
        assert_eq!(thread["cwd"], json!(folder));
        let part = &thread["turns"][0]["items"][0]["content"][0];
        assert_eq!(part["type"], "threadMessage");
        assert_eq!(part["fromThreadId"], json!(sender));
        assert_eq!(part["fromThreadName"], "Untitled");
        assert_eq!(part["fromProjectName"], "Home");
        assert_eq!(part["text"], said);
        assert_eq!(part["request"], json!(words));

        let requests = chat_requests(&server).await;
        let told = requests.iter().find(|body| was_passed_on(body)).unwrap();
        let told = told["messages"].to_string();
        assert!(!told.contains("Anna"), "{told}");
        assert!(told.contains(&format!("The message:\\n{said}")), "{told}");
        let quoted = format!("> {ASKED_FOR}");
        assert_eq!(told.contains(&quoted), words.is_some(), "{told}");
        // Theirs, but said elsewhere: what the second model is shown as such.
        let dir = koda._dir.as_ref().unwrap().path();
        assert_eq!(running_request(dir, started).await, json!(words));
        koda.stop().await;
    }
}

/// Where nobody answers, no message goes: a client that has Koda decide by
/// itself doesn't decide this.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_answers_for_the_user() {
    let server = model_of_two(
        vec![start_thread_call("s1", "Phones."), text("Not sent.")],
        vec![],
    )
    .await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let (work, _) = project(&mut client, &koda, "Work").await;
    let start = json!({"approvalPolicy": "never"});
    let started = client.request("thread/start", start).await.unwrap();
    let sender = started["thread"]["id"].as_str().unwrap().to_string();
    let lines = typed(&mut client, &sender, ASKED_FOR).await;
    let output = lines
        .iter()
        .find_map(|line| line["params"]["item"]["output"].as_str());
    let output = output.unwrap();
    assert!(output.contains("only the user can send this"), "{output}");
    let in_work = json!({"projectId": work});
    assert!(listed_ids(&mut client, in_work).await.is_empty());
    koda.stop().await;
}

/// A busy thread reads a message once it is idle, and a server that stops
/// meanwhile has it delivered by the next. The turn it starts can answer the
/// thread it is from, with the user's yes, and write to no other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_waits_for_a_busy_thread_and_doesnt_travel_on() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("project")).unwrap();
    let to_other = json!({"thread": "Other", "project": "Work", "message": "Phones."});
    let server = model(vec![
        // The other thread's turn, which waits for a yes.
        write_file("w1", "../outside.txt"),
        tool_call("m1", "MessageThread", to_other),
        text("It waits."),
        // The next server: the message's own turn.
        start_thread_call("s1", "On and on."),
        tool_call(
            "m2",
            "MessageThread",
            json!({"thread": "Sender", "message": "Done."}),
        ),
        text("Answered."),
    ])
    .await;
    let minute = Duration::from_secs(60);
    let koda = Server::start_in(dir.path(), config(&server), minute).await;
    let mut client = Client::ready(&koda).await;
    let folder = dir.path().join("project").canonicalize().unwrap();
    let new = json!({"name": "Work", "roots": [{"path": folder}]});
    let work = client.request("project/create", new).await.unwrap()["project"]["id"].clone();
    let other = thread_in(&mut client, work.as_str().unwrap()).await;
    let sender = client.start_thread().await;
    for (id, name) in [(&other, "Other"), (&sender, "Sender")] {
        let named = json!({"threadId": id, "name": name});
        client.request("thread/name/set", named).await.unwrap();
    }
    let blocked = asked_to_send(&mut client, &other, "Write it").await;
    assert_eq!(blocked["params"]["threadId"], json!(other));
    let asked = asked_to_send(&mut client, &sender, "Tell the other one").await;
    assert_eq!(asked["params"]["threadMessage"]["toThreadId"], json!(other));
    client
        .answer(&asked["id"], json!({"decision": "accept"}))
        .await;
    let lines = client.until_method("turn/completed").await;
    let told = lines.iter().any(|line| {
        let output = line["params"]["item"]["output"]
            .as_str()
            .unwrap_or_default();
        output.contains("is busy, so it reads the message once it is idle")
    });
    assert!(told, "{lines:#?}");
    koda.stop().await;

    let koda = Server::start_in(dir.path(), config(&server), minute).await;
    let mut client = Client::ready(&koda).await;
    let resume = json!({"threadId": other});
    client.request("thread/resume", resume).await.unwrap();
    let asked = client
        .until_method("item/toolCall/requestApproval")
        .await
        .last()
        .unwrap()
        .clone();
    let message = &asked["params"]["threadMessage"];
    assert_eq!(message["toThreadId"], json!(sender), "{asked}");
    assert_eq!(
        message["request"],
        Value::Null,
        "nobody typed anything here"
    );
    let last = chat_requests(&server).await.last().unwrap()["messages"].to_string();
    assert!(last.contains(PASSED_ON), "{last}");
    assert!(last.contains("so it can only answer that thread"), "{last}");
    client
        .answer(&asked["id"], json!({"decision": "decline"}))
        .await;
    client.until_method("turn/completed").await;
    let db = Database::init(&dir.path().join("config")).await.unwrap();
    assert_eq!(
        db.next_message(&other).await.unwrap(),
        None,
        "delivered once"
    );
    koda.stop().await;
}

/// Within a project a message that the user asked for goes at once, as the
/// second model finds; one they didn't ask for is asked about.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_within_a_project_goes_when_the_user_asked_for_it() {
    for (verdict, asks_first) in [("allow", false), ("block", true)] {
        let start = json!({
            "title": "Tests", "message": "Write the missing tests.",
            "request": "have the tests written in a thread of their own",
        });
        let replies = vec![calls("s1", "StartThread", start), says("Started.")];
        let model = checked_claude(replies, move |sent| {
            assert!(sent.contains("Write the missing tests."), "{sent}");
            verdict
        })
        .await;
        let koda = Server::start(claude_config(&model), Duration::from_secs(60)).await;
        let mut client = Client::ready(&koda).await;
        let (home, _) = project(&mut client, &koda, "Home").await;
        let sender = thread_in(&mut client, &home).await;
        let input = json!([{
            "type": "text", "typed": true,
            "text": "Please have the tests written in a thread of their own",
        }]);
        let turn = json!({"threadId": sender, "input": input});
        client.request("turn/start", turn).await.unwrap();
        if asks_first {
            let lines = client.until_method("item/toolCall/requestApproval").await;
            let asked = lines.last().unwrap();
            let message = &asked["params"]["threadMessage"];
            assert_eq!(message["toOtherProject"], false);
            assert_eq!(message["canReadSender"], true);
            client
                .answer(&asked["id"], json!({"decision": "accept"}))
                .await;
        }
        let lines = client.until_method("turn/completed").await;
        assert!(!lines.iter().any(asks), "{lines:#?}");
        let in_home = json!({"projectId": home});
        let threads = listed_ids(&mut client, in_home).await;
        let started: Vec<&String> = threads.iter().filter(|id| **id != sender).collect();
        assert_eq!(started.len(), 1, "{threads:?}");
        worked(&mut client, started[0]).await;
        koda.stop().await;
    }
}

const SECRET: &str = "SECRET-MARKER-731";

/// A made-up folder in `dir`, closed by the user's list: its note.
fn closed_note(dir: &Path) -> PathBuf {
    for folder in ["config", "project", "family"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    let note = dir.join("family/note.md");
    std::fs::write(&note, SECRET).unwrap();
    let list = format!("[folder_access]\n{:?} = \"ask\"\n", dir.join("family"));
    std::fs::write(dir.join("config/config.toml"), list).unwrap();
    note
}

/// A scheduled job's run, where nobody is there to ask, reads no closed folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_jobs_run_reads_no_closed_folder() {
    let dir = tempfile::tempdir().unwrap();
    let note = closed_note(dir.path());
    let read = |id: &str| tool_call(id, "Read", json!({"file_path": note}));
    let cat = json!({"command": format!("cat {}", note.display())});
    let cat = tool_call("c1", "Bash", cat);
    let ask = json!({"paths": [note], "reason": "The job needs it."});
    let ask = tool_call("a1", "RequestFolderAccess", ask);
    let model = model(vec![read("r1"), cat, ask, text("I couldn't.")]).await;
    let clock = TestClock::at("2026-12-26T08:59:00-06:00");
    let config = config(&model);
    let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
    let new = job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00");
    db.create_job(new, 0).await.unwrap();
    let mut client = Client::ready(&koda).await;
    clock.set("2026-12-26T09:00:05-06:00");
    run_that_is(&mut client, "completed").await;
    let requests = chat_requests(&model).await;
    assert_eq!(
        requests.len(),
        4,
        "the calls were answered, with nobody asked"
    );
    let sent = requests.last().unwrap()["messages"].to_string();
    assert!(sent.contains("Nobody is here to open"), "{sent}");
    assert!(sent.contains("closed to this thread"), "{sent}");
    assert!(!sent.contains(SECRET), "{sent}");
    koda.stop().await;
}

/// The model asks the user to open a closed file, and only they answer, in Auto
/// too. A yes for the turn ends with it, one for the thread doesn't; a no opens
/// nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_user_opens_a_closed_file_to_one_thread() {
    let dir = tempfile::tempdir().unwrap();
    let note = closed_note(dir.path());
    for (decision, in_turn, after) in [
        (json!("accept"), true, false),
        (json!("acceptForSession"), true, true),
        (json!("decline"), false, false),
        (
            json!({"declineWithFeedback": {"feedback": "Ask me later."}}),
            false,
            false,
        ),
    ] {
        let read = |id: &str| tool_call(id, "Read", json!({"file_path": note}));
        let ask = json!({"paths": [note], "reason": "It has the  date."});
        let model = model(vec![
            tool_call("a1", "RequestFolderAccess", ask),
            read("r1"),
            text("One."),
            read("r2"),
            text("Two."),
        ])
        .await;
        let minute = Duration::from_secs(60);
        let koda = Server::start_in(dir.path(), config(&model), minute).await;
        let mut client = Client::ready(&koda).await;
        let thread = client.start_thread().await;
        let turn = |text: &str| {
            json!({
                "threadId": thread, "input": [{"type": "text", "typed": true, "text": text}],
            })
        };
        client
            .request("turn/start", turn("When is it?"))
            .await
            .unwrap();
        let lines = client.until_method("item/toolCall/requestApproval").await;
        let asked = lines.last().unwrap();
        let wanted = &asked["params"]["folderAccess"];
        let real = note.canonicalize().unwrap();
        assert_eq!(wanted["paths"], json!([{"path": real, "kind": "file"}]));
        assert_eq!(wanted["reason"], "It has the date.");
        assert_eq!(asked["params"]["allowForSession"], true);
        client
            .answer(&asked["id"], json!({"decision": decision}))
            .await;
        client.until_method("turn/completed").await;
        client
            .request("turn/start", turn("And now?"))
            .await
            .unwrap();
        client.until_method("turn/completed").await;

        let requests = chat_requests(&model).await;
        assert!(
            requests[0]["tools"]
                .to_string()
                .contains("RequestFolderAccess")
        );
        let given = |at: usize| {
            let messages = requests[at]["messages"].as_array().unwrap();
            messages
                .iter()
                .rfind(|m| m["role"] == "tool")
                .unwrap()
                .to_string()
        };
        assert_eq!(
            given(2).contains(SECRET),
            in_turn,
            "{decision}: {}",
            given(2)
        );
        assert_eq!(given(4).contains(SECRET), after, "{decision}: {}", given(4));
        koda.stop().await;
    }
}

/// The list is saved over the protocol as the app sends it, and holds for a thread
/// that is open from its next step on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_closed_in_settings_is_closed_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let note = closed_note(dir.path());
    std::fs::write(dir.path().join("config/config.toml"), "").unwrap();
    let read = |id: &str| tool_call(id, "Read", json!({"file_path": note}));
    let model = model(vec![read("r1"), text("One."), read("r2"), text("Two.")]).await;
    let minute = Duration::from_secs(60);
    let koda = Server::start_in(dir.path(), config(&model), minute).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    for closed in [false, true] {
        let lines = typed(&mut client, &thread, "Read it").await;
        let read = json!(lines).to_string();
        assert_eq!(read.contains(SECRET), !closed, "{read}");
        let layers = json!({"includeLayers": true});
        let now = client.request("config/read", layers).await.unwrap();
        let list = json!({dir.path().join("family").to_str().unwrap(): "ask"});
        let edit = json!({"keyPath": "folder_access", "value": list, "mergeStrategy": "replace"});
        let write = json!({"edits": [edit], "expectedVersion": now["layers"][0]["version"]});
        client.request("config/batchWrite", write).await.unwrap();
    }
    koda.stop().await;
}

/// What is open for a turn closes with it when the user stops it, too. And the tool
/// is there only where something can be asked for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_closes_what_was_open_for_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let note = closed_note(dir.path());
    let ask = json!({"paths": [note], "reason": "It has the date."});
    let model = model(vec![
        tool_call("a1", "RequestFolderAccess", ask),
        tool_call("b1", "Bash", json!({"command": "echo on; sleep 30"})),
        tool_call("r1", "Read", json!({"file_path": note})),
        text("Closed."),
        text("Nothing is private now."),
    ])
    .await;
    let minute = Duration::from_secs(60);
    let koda = Server::start_in(dir.path(), config(&model), minute).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let turn = |text: &str| {
        json!({
            "threadId": thread, "input": [{"type": "text", "typed": true, "text": text}],
        })
    };
    let started = client
        .request("turn/start", turn("When is it?"))
        .await
        .unwrap();
    let lines = client.until_method("item/toolCall/requestApproval").await;
    let asked = lines.last().unwrap()["id"].clone();
    client.answer(&asked, json!({"decision": "accept"})).await;
    let sleeps = |l: &Value| l["method"] == "item/started" && l["params"]["item"]["id"] == "b1";
    client.until(sleeps).await;
    let stop = json!({"threadId": thread, "turnId": started["turn"]["id"]});
    client.request("turn/interrupt", stop).await.unwrap();
    client.until_method("turn/completed").await;
    client
        .request("turn/start", turn("And now?"))
        .await
        .unwrap();
    client.until_method("turn/completed").await;
    std::fs::write(dir.path().join("config/config.toml"), "").unwrap();
    client
        .request("turn/start", turn("And now?"))
        .await
        .unwrap();
    client.until_method("turn/completed").await;
    let requests = chat_requests(&model).await;
    let read = requests[3]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .to_string();
    assert!(read.contains("closed to this thread"), "{read}");
    let offered = |at: usize| {
        requests[at]["tools"]
            .to_string()
            .contains("RequestFolderAccess")
    };
    assert!(offered(3) && !offered(4));
    koda.stop().await;
}

/// `ListProjects` names every project, and the threads only of those that this
/// one may read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_projects_are_listed_without_what_is_closed() {
    let server = model(vec![
        tool_call("l1", "ListProjects", json!({})),
        text("Listed."),
    ])
    .await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let mut threads = Vec::new();
    for (name, open) in [("Home", false), ("Work", false), ("Club", true)] {
        let (id, _) = project(&mut client, &koda, name).await;
        let change = json!({
            "projectId": id, "openToOthers": open, "instructions": format!("{name} matters."),
        });
        client.request("project/update", change).await.unwrap();
        let thread = thread_in(&mut client, &id).await;
        let named = json!({"threadId": thread, "name": format!("In {name}")});
        client.request("thread/name/set", named).await.unwrap();
        threads.push((id, thread));
    }
    let caller = thread_in(&mut client, &threads[0].0).await;
    let lines = typed(&mut client, &caller, "Which projects are there?").await;
    let output = lines
        .iter()
        .find_map(|line| line["params"]["item"]["output"].as_str());
    let output = output.unwrap();
    for (text, there) in [
        ("Project \"Home\", this thread's", true),
        ("Project \"Work\"", true),
        ("Project \"Club\"", true),
        ("\"In Home\": idle", true),
        ("In Work", false),
        ("Work matters.", false),
        ("For: Club matters.", true),
        ("\"In Club\": idle", true),
    ] {
        assert_eq!(output.contains(text), there, "{text}: {output}");
    }
    assert!(!output.contains(&threads[1].1), "{output}");
    koda.stop().await;
}

/// A thread in Plan gets nothing done in Auto by way of another without a yes,
/// though the user asked for the message, and one it starts is in Plan too. A
/// message whose thread went to another project while the question was open
/// isn't sent. All of the prompt that asked goes along, also what comes after a
/// quote in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_goes_only_where_and_as_the_user_saw() {
    const PROMPT: &str = "Pass this on to the tests thread:\n> assertion failed\n\nOnly look.";
    let request = "Pass this on to the tests thread";
    let to_tests = json!({"thread": "Tests", "message": "It fails.", "request": request});
    let new = json!({"title": "New", "message": "It fails.", "request": request});
    let replies = vec![
        calls("m1", "MessageThread", to_tests),
        says("Not sent."),
        calls("s1", "StartThread", new),
        says("Started."),
        says("Looked at it."),
    ];
    let model = checked_claude(replies, |_| "allow").await;
    let koda = Server::start(claude_config(&model), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let (home, _) = project(&mut client, &koda, "Home").await;
    let (work, _) = project(&mut client, &koda, "Work").await;
    let tests = thread_in(&mut client, &home).await;
    let named = json!({"threadId": tests, "name": "Tests"});
    client.request("thread/name/set", named).await.unwrap();
    let plan = json!({"projectId": home, "config": {"mode": "plan"}});
    let sender = client.request("thread/start", plan).await.unwrap();
    let sender = sender["thread"]["id"].as_str().unwrap().to_string();

    let asked = asked_to_send(&mut client, &sender, PROMPT).await;
    let message = &asked["params"]["threadMessage"];
    assert_eq!(message["mode"], "auto");
    assert_eq!(message["toOtherProject"], false);
    let words = "Pass this on to the tests thread:\nOnly look.";
    assert_eq!(message["request"], words);
    let moved = json!({"threadId": tests, "projectId": work});
    client
        .request("thread/metadata/update", moved)
        .await
        .unwrap();
    client
        .answer(&asked["id"], json!({"decision": "accept"}))
        .await;
    let lines = client.until_method("turn/completed").await;
    let output = lines
        .iter()
        .find_map(|line| line["params"]["item"]["output"].as_str());
    let output = output.unwrap();
    assert!(
        output.contains("has changed since the user saw it"),
        "{output}"
    );
    let read = json!({"threadId": tests, "includeTurns": true});
    let read = client.request("thread/read", read).await.unwrap();
    assert_eq!(read["thread"]["turns"], Value::Null, "nothing in it");

    // Plan to Plan needs no yes.
    let lines = typed(&mut client, &sender, PROMPT).await;
    assert!(!lines.iter().any(asks), "{lines:#?}");
    let in_home = listed_ids(&mut client, json!({"projectId": home})).await;
    let started = in_home.iter().find(|id| **id != sender).unwrap();
    assert_eq!(worked(&mut client, started).await["mode"], "plan");
    koda.stop().await;
}

/// A message isn't delivered to a thread that changed while it waited, so that
/// it is no more what the user sent it to: the thread it is from hears of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_comes_back_when_its_thread_changed() {
    let to_other = json!({"thread": "Other", "project": "Work", "message": "Phones."});
    let server = model(vec![
        write_file("w1", "../outside.txt"),
        tool_call("m1", "MessageThread", to_other),
        text("It waits."),
        text("Left it."),
        text("It wasn't delivered."),
    ])
    .await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let mut client = Client::ready(&koda).await;
    let (work, _) = project(&mut client, &koda, "Work").await;
    let (home, _) = project(&mut client, &koda, "Home").await;
    let other = thread_in(&mut client, &work).await;
    let named = json!({"threadId": other, "name": "Other"});
    client.request("thread/name/set", named).await.unwrap();
    let sender = client.start_thread().await;
    let blocked = asked_to_send(&mut client, &other, "Write it").await;
    let asked = asked_to_send(&mut client, &sender, "Tell the other one").await;
    client
        .answer(&asked["id"], json!({"decision": "accept"}))
        .await;
    client.until_method("turn/completed").await;
    let moved = json!({"threadId": other, "projectId": home});
    client
        .request("thread/metadata/update", moved)
        .await
        .unwrap();
    client
        .answer(&blocked["id"], json!({"decision": "decline"}))
        .await;
    client.until_method("turn/completed").await;

    // A turn of the sender's, which Koda starts.
    let lines = client.until_method("turn/completed").await;
    assert_eq!(lines.last().unwrap()["params"]["threadId"], json!(sender));
    let last = chat_requests(&server).await.last().unwrap()["messages"].to_string();
    assert!(
        last.contains("went to another project while the message waited"),
        "{last}"
    );
    let read = json!({"threadId": other, "includeTurns": true});
    let read = client.request("thread/read", read).await.unwrap();
    assert_eq!(
        read["thread"]["turns"].as_array().unwrap().len(),
        1,
        "{read}"
    );
    koda.stop().await;
}

/// A thread whose sender can't be told that its message wasn't delivered goes on
/// with what waits behind it, and the sender hears of it once it is back. What
/// it is told of names no thread that holds a secret.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_holds_up_no_other_while_its_sender_is_away() {
    const SECRET: &str = "Anna leaves in March, and that is all anybody may know of it. \
                          [confidential] Write it";
    let to = |text: &str| json!({"thread": "Other", "project": "Work", "message": text});
    let server = model(vec![
        write_file("w1", "../outside.txt"),
        tool_call("m1", "MessageThread", to("One.")),
        text("It waits."),
        text("Left it."),
        tool_call("m2", "MessageThread", to("Two.")),
    ])
    .await;
    let koda = Server::start(config(&server), Duration::from_secs(60)).await;
    let dir = koda._dir.as_ref().unwrap().path().to_path_buf();
    let db = Database::init(&dir.join("config")).await.unwrap();
    let mut client = Client::ready(&koda).await;
    let (work, _) = project(&mut client, &koda, "Work").await;
    let other = thread_in(&mut client, &work).await;
    let blocked = asked_to_send(&mut client, &other, SECRET).await;
    let read = json!({"threadId": other});
    let read = client.request("thread/read", read).await.unwrap();
    let name = read["thread"]["name"].as_str().unwrap();
    assert_eq!(name, "[confidential] Anna leaves in March, and that is a");
    let sender = client.start_thread().await;
    let named = json!({"threadId": other, "name": "Other"});
    client.request("thread/name/set", named).await.unwrap();
    let asked = asked_to_send(&mut client, &sender, "Tell the other one").await;
    client
        .answer(&asked["id"], json!({"decision": "accept"}))
        .await;
    client.until_method("turn/completed").await;
    let archive = json!({"threadId": sender});
    client.request("thread/archive", archive).await.unwrap();
    let out = json!({"threadId": other, "projectId": ""});
    client.request("thread/metadata/update", out).await.unwrap();
    client
        .answer(&blocked["id"], json!({"decision": "decline"}))
        .await;
    client.until_method("turn/completed").await;

    // Off the list, though its sender is away; what that is told waits.
    let deadline = Instant::now() + WAIT;
    while db.next_message(&other).await.unwrap().is_some() {
        assert!(Instant::now() < deadline, "the message still waits");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (_, word) = db.next_message(&sender).await.unwrap().unwrap();
    assert!(word.contains("wasn't delivered"), "{word}");
    assert!(
        word.contains("Untitled") && !word.contains("Anna"),
        "{word}"
    );

    let back = json!({"threadId": other, "projectId": work});
    client
        .request("thread/metadata/update", back)
        .await
        .unwrap();
    let second = client.start_thread().await;
    let asked = asked_to_send(&mut client, &second, "Tell the other one").await;
    client
        .answer(&asked["id"], json!({"decision": "accept"}))
        .await;
    let deadline = Instant::now() + WAIT;
    loop {
        let read = json!({"threadId": other, "includeTurns": true});
        let read = client.request("thread/read", read).await.unwrap();
        let read = read.to_string();
        if read.contains("Two.") {
            assert!(!read.contains("One."), "{read}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the second one didn't come: {read}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    koda.stop().await;
}

/// Koda with a stand-in for what reads the Mac's apps, and Calendar on for the
/// made-up calendar "Home".
fn with_calendar(dir: &Path) {
    let reader = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-mac-reader.sh");
    koda_config::runtime_env::set("KODA_MAC_READER", reader);
    std::fs::create_dir_all(dir.join("config")).unwrap();
    let on = "[mac_apps.calendar]\nenabled = true\n\
              calendars = [{ id = \"cal-home\", name = \"Home\", account = \"iCloud\" }]\n";
    std::fs::write(dir.join("config/config.toml"), on).unwrap();
}

fn week(id: &str) -> ResponseTemplate {
    let week = json!({"from": "2027-01-04", "to": "2027-01-10", "reason": "To see the  week."});
    tool_call(id, "ReadCalendar", week)
}

/// The first read in a thread asks the user, in Auto too, and names what would be
/// read and where it goes. A yes for the thread holds after Koda starts again; one
/// for every thread is kept in the settings; a no reads nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_asks_once_before_it_reads_the_calendar() {
    for (decision, reads, asks_again, asks_elsewhere) in [
        (json!("accept"), true, true, true),
        (json!("acceptForSession"), true, false, true),
        (json!("acceptAlways"), true, false, false),
        (json!("decline"), false, true, true),
        // Off, so there is nothing to ask about.
        (json!("declineAlways"), false, false, false),
        (
            json!({"declineWithFeedback": {"feedback": "Look at the note."}}),
            false,
            true,
            true,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        with_calendar(dir.path());
        let model = model(vec![
            week("c1"),
            text("One."),
            week("c2"),
            text("Two."),
            week("c3"),
            text("Three."),
        ])
        .await;
        let minute = Duration::from_secs(60);
        let koda = Server::start_in(dir.path(), config(&model), minute).await;
        let mut client = Client::ready(&koda).await;
        let thread = client.start_thread().await;
        let turn = json!({
            "threadId": thread, "input": [{"type": "text", "typed": true, "text": "This week?"}],
        });
        client.request("turn/start", turn).await.unwrap();
        let lines = client.until_method("item/toolCall/requestApproval").await;
        let asked = &lines.last().unwrap()["params"];
        assert_eq!(asked["macApps"]["app"], "calendar");
        assert_eq!(asked["macApps"]["names"], json!(["Home"]));
        assert_eq!(asked["macApps"]["reason"], "To see the week.");
        assert_eq!(asked["macApps"]["place"], "thisComputer");
        let id = lines.last().unwrap()["id"].clone();
        client.answer(&id, json!({"decision": decision})).await;
        let lines = client.until_method("turn/completed").await;
        let done = |l: &&Value| {
            l["method"] == "item/completed" && l["params"]["item"]["tool"] == "ReadCalendar"
        };
        let item = lines.iter().find(done).unwrap()["params"]["item"].clone();
        let output = item["output"].as_str().unwrap();
        assert_eq!(output.contains("Dentist"), reads, "{decision}: {output}");
        assert!(!output.contains("NOT-PICKED"), "{output}");
        let reading = &item["macAppReading"];
        assert_eq!(reading.is_object(), reads, "{decision}: {item}");
        if reads {
            assert_eq!(reading["count"], 2);
            assert_eq!(reading["names"], json!(["Home"]));
            assert_eq!(reading["from"], "2027-01-04");
        }
        // The thread as it is opened again, by another Koda.
        koda.stop().await;
        let koda = Server::start_in(dir.path(), config(&model), minute).await;
        let mut client = Client::ready(&koda).await;
        let resume = json!({"threadId": thread});
        client.request("thread/resume", resume).await.unwrap();
        let other = client.start_thread().await;
        for (thread, asks_there) in [(&thread, asks_again), (&other, asks_elsewhere)] {
            let turn = json!({
                "threadId": thread, "input": [{"type": "text", "typed": true, "text": "And?"}],
            });
            client.request("turn/start", turn).await.unwrap();
            let next = |l: &Value| asks(l) || l["method"] == "turn/completed";
            let lines = client.until(next).await;
            let last = lines.last().unwrap();
            assert_eq!(asks(last), asks_there, "{decision}: {last}");
            if asks_there {
                let no = json!({"decision": "decline"});
                client.answer(&last["id"], no).await;
                client.until_method("turn/completed").await;
            }
        }
        koda.stop().await;
    }
}

/// The tool is there only while Calendar is on with a calendar picked, from the
/// next turn on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_calendar_is_offered_only_while_it_is_on() {
    let dir = tempfile::tempdir().unwrap();
    with_calendar(dir.path());
    std::fs::write(dir.path().join("config/config.toml"), "").unwrap();
    let model = model(vec![week("c1"), text("1"), text("2"), text("3"), text("4")]).await;
    let minute = Duration::from_secs(60);
    let koda = Server::start_in(dir.path(), config(&model), minute).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    // Called though it wasn't offered.
    let lines = typed(&mut client, &thread, "One").await;
    assert!(!lines.iter().any(asks), "{lines:#?}");
    assert!(!json!(lines).to_string().contains("Dentist"));
    let picked = json!([{"id": "cal-home", "name": "Home", "account": "iCloud"}]);
    for (key, value) in [
        ("mac_apps.calendar.enabled", json!(true)),
        ("mac_apps.calendar.calendars", picked),
        ("mac_apps.calendar.enabled", json!(false)),
    ] {
        let edit = json!({"keyPath": key, "value": value, "mergeStrategy": "replace"});
        let write = json!({"edits": [edit]});
        client.request("config/batchWrite", write).await.unwrap();
        typed(&mut client, &thread, "Next").await;
    }
    let offered: Vec<bool> = chat_requests(&model)
        .await
        .iter()
        .map(|request| request["tools"].to_string().contains("ReadCalendar"))
        .collect();
    assert_eq!(offered, [false, false, false, true, false]);
    koda.stop().await;
}

/// A scheduled run has nobody to say yes, so it reads only where the user turned
/// the question off.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_jobs_run_reads_the_calendar_only_without_the_question() {
    for ask in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        with_calendar(dir.path());
        let file = dir.path().join("config/config.toml");
        let on = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("[mac_apps]\nask = {ask}\n{on}")).unwrap();
        let model = model(vec![week("c1"), text("Done.")]).await;
        let clock = TestClock::at("2026-12-26T08:59:00-06:00");
        let config = config(&model);
        let (koda, db) = serve_jobs(dir.path(), config.clone(), &clock, Options::default()).await;
        let new = job(dir.path(), &config, daily(), "2026-12-26T09:00:00-06:00");
        db.create_job(new, 0).await.unwrap();
        let mut client = Client::ready(&koda).await;
        clock.set("2026-12-26T09:00:05-06:00");
        run_that_is(&mut client, "completed").await;
        let sent = chat_requests(&model).await.last().unwrap()["messages"].to_string();
        assert_eq!(sent.contains("Dentist"), !ask, "{sent}");
        assert_eq!(sent.contains("Nobody is here to say"), ask, "{sent}");
        koda.stop().await;
    }
}

/// Settings gets the Mac's calendars with those that are picked marked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_shows_the_macs_calendars() {
    let dir = tempfile::tempdir().unwrap();
    with_calendar(dir.path());
    let model = model(vec![]).await;
    let minute = Duration::from_secs(60);
    let koda = Server::start_in(dir.path(), config(&model), minute).await;
    let mut client = Client::ready(&koda).await;
    let shown = json!({
        "supported": true, "ask": true,
        "calendar": {
            "enabled": true, "ask": true, "access": "granted",
            "calendars": [
                {"id": "cal-home", "name": "Home", "account": "iCloud", "chosen": true},
                {"id": "cal-other", "name": "Work", "account": "Exchange", "chosen": false},
            ],
        },
        // Not looked at while it is off, as that can put Koda on a list of macOS's.
        "mail": {"enabled": false, "ask": true, "access": "notAsked", "accounts": []},
        "messages": {"enabled": false, "ask": true, "access": "notAsked"},
    });
    let read = client.request("macApps/read", json!({})).await.unwrap();
    assert_eq!(read, shown);
    let ask = json!({"app": "calendar"});
    let asked = client.request("macApps/access/request", ask).await.unwrap();
    assert_eq!(asked, shown);
    koda.stop().await;
}

/// Put a stand-in for the reader in `dir` whose Mac says `access`, and whose user
/// gives macOS `answer`.
fn with_access(dir: &Path, access: &str, answer: &str) {
    with_calendar(dir);
    let reader = dir.join("reader.sh");
    let fake = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-mac-reader.sh");
    std::fs::copy(fake, &reader).unwrap();
    std::fs::write(dir.join("access"), access).unwrap();
    std::fs::write(dir.join("answer"), answer).unwrap();
    koda_config::runtime_env::set("KODA_MAC_READER", reader.to_str().unwrap());
}

/// macOS asks for its permission again after some updates: it does when a person is
/// there, and never for a scheduled run. A no is said, and what the user turned on
/// in Settings asks at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn macos_asks_only_where_somebody_is_there() {
    let minute = Duration::from_secs(60);
    for (answer, reads) in [("granted", true), ("refused", false)] {
        let dir = tempfile::tempdir().unwrap();
        with_access(dir.path(), "notAsked", answer);
        let file = dir.path().join("config/config.toml");
        let on = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("[mac_apps]\nask = false\n{on}")).unwrap();
        let access = || std::fs::read_to_string(dir.path().join("access")).unwrap();

        let jobs = model(vec![week("c1"), text("Done.")]).await;
        let clock = TestClock::at("2026-12-26T08:59:00-06:00");
        let config_of_jobs = config(&jobs);
        let (koda, db) = serve_jobs(
            dir.path(),
            config_of_jobs.clone(),
            &clock,
            Options::default(),
        )
        .await;
        let new = job(
            dir.path(),
            &config_of_jobs,
            daily(),
            "2026-12-26T09:00:00-06:00",
        );
        db.create_job(new, 0).await.unwrap();
        let mut client = Client::ready(&koda).await;
        clock.set("2026-12-26T09:00:05-06:00");
        run_that_is(&mut client, "completed").await;
        let sent = chat_requests(&jobs).await.last().unwrap()["messages"].to_string();
        assert!(sent.contains("macOS doesn't let Koda read"), "{sent}");
        assert_eq!(access(), "notAsked");
        // Looking in Settings doesn't ask either.
        let shown = client.request("macApps/read", json!({})).await.unwrap();
        assert_eq!(shown["calendar"]["access"], "notAsked");
        assert_eq!(access(), "notAsked");
        koda.stop().await;

        let model = model(vec![week("c1"), text("Done.")]).await;
        let koda = Server::start_in(dir.path(), config(&model), minute).await;
        let mut client = Client::ready(&koda).await;
        let thread = client.start_thread().await;
        typed(&mut client, &thread, "This week?").await;
        let sent = chat_requests(&model).await.last().unwrap()["messages"].to_string();
        assert_eq!(sent.contains("Dentist"), reads, "{sent}");
        assert_eq!(sent.contains("macOS doesn't let Koda read"), !reads);
        std::fs::write(dir.path().join("access"), "notAsked").unwrap();
        let ask = json!({"app": "calendar"});
        let asked = client.request("macApps/access/request", ask).await.unwrap();
        assert_eq!(asked["calendar"]["access"], answer);
        koda.stop().await;
    }
}

/// A calendar that was picked and isn't there is named to the model and in Settings,
/// and not among those read; with none of them left, nothing is read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_picked_calendar_that_is_gone_is_said() {
    for home in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        with_calendar(dir.path());
        let travel = "{ id = \"cal-gone\", name = \"Work\", account = \"Exchange\" }";
        let home = if home { "{ name = \"Home\" }, " } else { "" };
        let on = format!(
            "[mac_apps]\nask = false\n[mac_apps.calendar]\nenabled = true\n\
             calendars = [{home}{travel}]\n"
        );
        std::fs::write(dir.path().join("config/config.toml"), on).unwrap();
        let model = model(vec![week("c1"), text("Done.")]).await;
        let minute = Duration::from_secs(60);
        let koda = Server::start_in(dir.path(), config(&model), minute).await;
        let mut client = Client::ready(&koda).await;
        let thread = client.start_thread().await;
        let lines = json!(typed(&mut client, &thread, "This week?").await).to_string();
        assert!(
            !lines.contains("NOT-PICKED"),
            "another has its name: {lines}"
        );
        if home.is_empty() {
            assert!(lines.contains("None of the calendars"), "{lines}");
        } else {
            assert!(lines.contains("aren't on this Mac now: Work"), "{lines}");
            assert!(lines.contains("\"names\":[\"Home\"]"), "{lines}");
        }
        let shown = client.request("macApps/read", json!({})).await.unwrap();
        let gone = json!({
            "id": "cal-gone", "name": "Work", "account": "Exchange", "chosen": true, "missing": true,
        });
        let calendars = shown["calendar"]["calendars"].as_array().unwrap();
        assert!(calendars.contains(&gone), "{shown}");
        koda.stop().await;
    }
}

/// A yes is for what was asked: nothing is read if the user turned Calendar off or
/// picked another calendar while the question waited.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_yes_doesnt_cover_what_changed_meanwhile() {
    let other = json!([{"id": "cal-other", "name": "Work", "account": "Exchange"}]);
    let days = json!({"from": "2027-01-04", "to": "2027-01-10", "reason": "To see."});
    let others = json!([{"id": "acc-other", "name": "Others", "address": "other@example.com"}]);
    for (tool, key, value) in [
        ("ReadCalendar", "mac_apps.calendar.enabled", json!(false)),
        ("ReadCalendar", "mac_apps.calendar.calendars", other),
        ("SearchMail", "mac_apps.mail.accounts", others),
        ("ReadMessages", "mac_apps.messages.enabled", json!(false)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        with_calendar(dir.path());
        let file = dir.path().join("config/config.toml");
        let mut on = std::fs::read_to_string(&file).unwrap();
        on.push_str("[mac_apps.mail]\nenabled = true\naccounts = [{ name = \"iCloud\" }]\n");
        on.push_str("[mac_apps.messages]\nenabled = true\n");
        std::fs::write(&file, on).unwrap();
        let model = model(vec![tool_call("c1", tool, days.clone()), text("Done.")]).await;
        let minute = Duration::from_secs(60);
        let koda = Server::start_in(dir.path(), config(&model), minute).await;
        let mut client = Client::ready(&koda).await;
        let thread = client.start_thread().await;
        let input = json!([{"type": "text", "typed": true, "text": "This week?"}]);
        let turn = json!({"threadId": thread, "input": input});
        client.request("turn/start", turn).await.unwrap();
        let lines = client.until_method("item/toolCall/requestApproval").await;
        let id = lines.last().unwrap()["id"].clone();
        let edit = json!({"keyPath": key, "value": value, "mergeStrategy": "replace"});
        let write = json!({"edits": [edit]});
        client.request("config/batchWrite", write).await.unwrap();
        let yes = json!({"decision": "acceptForSession"});
        client.answer(&id, yes).await;
        let lines = json!(client.until_method("turn/completed").await).to_string();
        assert!(lines.contains("so nothing was read"), "{key}: {lines}");
        for read in ["Dentist", "NOT-PICKED", "Trip form", "Saturday at 2"] {
            assert!(!lines.contains(read), "{key}: {lines}");
        }
        koda.stop().await;
    }
}

/// Each app has its own question: a yes to the calendar is none to the mail, and the
/// one to the mail covers its search and its emails. Only what came to the accounts
/// picked is found and read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mail_is_found_and_read_after_one_question() {
    let dir = tempfile::tempdir().unwrap();
    with_calendar(dir.path());
    let search = json!({
        "from": "2027-01-04", "to": "2027-01-10", "unanswered": true, "unread": true,
        "reason": "To see who waits.",
    });
    let whole = json!({"ids": [1, 3], "reason": "To see what they need."});
    let model = model(vec![
        week("c1"),
        text("One."),
        tool_call("m1", "SearchMail", search),
        tool_call("m2", "ReadMail", whole),
        week("c2"),
        text("Two."),
    ])
    .await;
    let minute = Duration::from_secs(60);
    let koda = Server::start_in(dir.path(), config(&model), minute).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let mine = json!([{"id": "acc-mine", "name": "iCloud", "address": "me@example.com"}]);
    let mut calls = Vec::new();
    for turn in ["The week?", "Who waits for me?"] {
        let input = json!([{"type": "text", "typed": true, "text": turn}]);
        let turn = json!({"threadId": thread, "input": input});
        client.request("turn/start", turn).await.unwrap();
        let lines = client.until_method("item/toolCall/requestApproval").await;
        let asked = lines.last().unwrap();
        let app = if calls.is_empty() { "calendar" } else { "mail" };
        assert_eq!(asked["params"]["macApps"]["app"], app, "{asked}");
        let yes = json!({"decision": "acceptForSession"});
        client.answer(&asked["id"], yes).await;
        let lines = client.until_method("turn/completed").await;
        assert!(!lines.iter().any(asks), "one question: {lines:#?}");
        let done = lines.iter().filter(|l| {
            l["method"] == "item/completed" && l["params"]["item"]["type"] == "toolCall"
        });
        calls.extend(done.map(|l| l["params"]["item"].clone()));
        for (key, value) in [("enabled", json!(true)), ("accounts", mine.clone())] {
            let key = format!("mac_apps.mail.{key}");
            let edit = json!({"keyPath": key, "value": value, "mergeStrategy": "replace"});
            let write = json!({"edits": [edit]});
            client.request("config/batchWrite", write).await.unwrap();
        }
    }
    assert_eq!(calls.len(), 4, "{calls:#?}");
    let output = |at: usize| calls[at]["output"].as_str().unwrap();
    assert!(output(1).contains("Trip form") && !output(1).contains("Lesson"));
    assert!(output(2).contains("send it by Wednesday"), "{}", output(2));
    assert!(output(2).contains("account you can read: 3."));
    assert!(!json!(calls).to_string().contains("NOT-PICKED"));
    let search = &calls[1]["macAppReading"];
    assert_eq!(
        (&search["found"], &search["unanswered"]),
        (&json!(1), &json!(true))
    );
    assert_eq!(search["unread"], true);
    assert!(output(1).contains("in iCloud, not answered, unread."));
    let read = &calls[2]["macAppReading"];
    assert_eq!(
        (&read["count"], &read["names"]),
        (&json!(1), &json!(["iCloud"]))
    );
    koda.stop().await;
}

/// Messages is read once it is on, after the same question, and only then.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn messages_are_read_once_they_are_on() {
    let dir = tempfile::tempdir().unwrap();
    with_calendar(dir.path());
    let read = |id: &str| {
        let ask = json!({
            "from": "2027-01-04", "to": "2027-01-10", "unanswered": true, "unread": true,
            "reason": "To see who waits.",
        });
        tool_call(id, "ReadMessages", ask)
    };
    let model = model(vec![read("m1"), text("One."), read("m2"), text("Two.")]).await;
    let minute = Duration::from_secs(60);
    let koda = Server::start_in(dir.path(), config(&model), minute).await;
    let mut client = Client::ready(&koda).await;
    let thread = client.start_thread().await;
    let lines = typed(&mut client, &thread, "Who waits?").await;
    let lines = json!(lines).to_string();
    assert!(!lines.contains("Saturday at 2") && !lines.contains("requestApproval"));
    let edit = json!({
        "keyPath": "mac_apps.messages.enabled", "value": true, "mergeStrategy": "replace",
    });
    let write = json!({"edits": [edit]});
    client.request("config/batchWrite", write).await.unwrap();
    let shown = client.request("macApps/read", json!({})).await.unwrap();
    let on = json!({"enabled": true, "ask": true, "access": "granted"});
    assert_eq!(shown["messages"], on);
    let input = json!([{"type": "text", "typed": true, "text": "And now?"}]);
    let turn = json!({"threadId": thread, "input": input});
    client.request("turn/start", turn).await.unwrap();
    let lines = client.until_method("item/toolCall/requestApproval").await;
    let asked = lines.last().unwrap();
    let about = &asked["params"]["macApps"];
    assert_eq!(
        (&about["app"], &about["names"]),
        (&json!("messages"), &json!([]))
    );
    let yes = json!({"decision": "acceptForSession"});
    client.answer(&asked["id"], yes).await;
    let lines = client.until_method("turn/completed").await;
    let done = |l: &&Value| {
        l["method"] == "item/completed" && l["params"]["item"]["tool"] == "ReadMessages"
    };
    let item = &lines.iter().find(done).unwrap()["params"]["item"];
    let output = item["output"].as_str().unwrap();
    assert!(output.contains("Can we do Saturday at 2?"), "{output}");
    assert!(!output.contains("See you"), "answered: {output}");
    assert!(output.contains("from \"Dana\" (unread)"), "{output}");
    assert_eq!(item["macAppReading"]["count"], 1);
    assert_eq!(item["macAppReading"]["unread"], true);
    koda.stop().await;
}

/// Held by the tests that say where dictation's program and model are, which is for the
/// whole process.
static DICTATION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The model for speech recognition comes once a client asks for it, and every client
/// hears that it is there. (How a download goes wrong and goes on: `dictation/model.rs`.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_downloads_the_model_for_dictation_and_all_hear_of_it() {
    let _alone = DICTATION.lock().await;
    // It sends the file once: a second request would wait without end.
    let files = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/model.bin", files.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut stream, _) = files.accept().await.unwrap();
        let _ = stream.read(&mut [0; 4096]).await;
        let sent = b"HTTP/1.1 200 OK\r\ncontent-length: 7\r\nconnection: close\r\n\r\na model";
        stream.write_all(sent).await.unwrap();
    });
    let file = json!([{
        "name": "model.bin", "url": url, "size": 7,
        "sha256": "97ff8a35544dcf40ad84047074439dd6aa3a0be469ea578a1b1c017d939ec61c",
    }]);
    koda_config::runtime_env::set("KODA_DICTATION_FILES", file.to_string());
    let program = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-dictation.sh");
    koda_config::runtime_env::set("KODA_DICTATION_PROGRAM", program);
    let model = FakeLlmServer::spawn().await;
    let dir = tempfile::tempdir().unwrap();
    let koda = Server::start_in_with(dir.path(), config(&model), Options::default()).await;
    let (mut one, mut other) = (Client::ready(&koda).await, Client::ready(&koda).await);

    let read = one.request("dictation/read", json!({})).await.unwrap();
    let missing = json!({"state": "missing", "downloadedBytes": 0, "totalBytes": 7});
    assert_eq!(read, json!({"supported": true, "model": missing}));
    let begun = one
        .request("dictation/model/download", json!({}))
        .await
        .unwrap();
    assert_eq!(begun["model"]["state"], "downloading");
    let ready = json!({"state": "ready", "downloadedBytes": 7, "totalBytes": 7});
    for client in [&mut one, &mut other] {
        let ended = |line: &Value| line["params"]["model"]["state"] == "ready";
        let told = client.until(ended).await.pop().unwrap();
        assert_eq!(told["method"], "dictation/model/updated");
        assert_eq!(told["params"]["model"], ready);
    }
    // Its program is made ready for the first dictation.
    let config_file = args(dir.path()).config_file;
    let place = config_file.path().parent().unwrap().join("dictation");
    let deadline = Instant::now() + WAIT;
    while !std::fs::read_to_string(place.join("model.bin.heard"))
        .is_ok_and(|heard| heard.starts_with("started"))
    {
        assert!(Instant::now() < deadline, "the program wasn't started");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // There already: nothing is fetched, and there is nothing to cancel.
    let again = other
        .request("dictation/model/download", json!({}))
        .await
        .unwrap();
    assert_eq!(again["model"], ready);
    let cancelled = other
        .request("dictation/model/cancel", json!({}))
        .await
        .unwrap();
    assert_eq!(cancelled["model"], ready);
    koda.stop().await;
}

/// A dictation from its first sound to its text, on the connection that has it, with the
/// names of the project it is about. (What goes wrong: `dictation/speech.rs`.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_dictates_and_only_it_hears_the_words() {
    let _alone = DICTATION.lock().await;
    let program = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-dictation.sh");
    let files = json!([
        {"name": "detector", "url": "", "size": 1, "sha256": ""},
        {"name": "model", "url": "", "size": 1, "sha256": ""},
    ]);
    koda_config::runtime_env::set("KODA_DICTATION_FILES", files.to_string());
    koda_config::runtime_env::set("KODA_DICTATION_PROGRAM", program);
    let model = FakeLlmServer::spawn().await;
    let dir = tempfile::tempdir().unwrap();
    let koda = Server::start_in(dir.path(), config(&model), Duration::from_secs(60)).await;
    let (mut one, mut other) = (Client::ready(&koda).await, Client::ready(&koda).await);
    let refused = one.request("dictation/start", json!({})).await.unwrap_err();
    assert_eq!(refused["message"], "the model for dictation isn't here");

    // Beside the config file. Both are the size they should be.
    let config_file = args(dir.path()).config_file;
    let place = config_file.path().parent().unwrap().join("dictation");
    std::fs::create_dir_all(&place).unwrap();
    for name in ["detector", "model"] {
        std::fs::write(place.join(name), "x").unwrap();
    }
    let new = json!({"name": "Rainy Days", "roots": []});
    let made = one.request("project/create", new).await.unwrap();
    let project = &made["project"]["id"];
    let about = json!({"cwd": dir.path().join("project"), "projectId": project});
    let begun = one.request("dictation/start", about).await.unwrap();
    let id = begun["dictationId"].clone();
    let sound = json!({"dictationId": id, "audio": "AAAA"});
    let taken = one.request("dictation/appendAudio", sound.clone()).await;
    assert_eq!(taken, Ok(json!({})));
    let refused = other
        .request("dictation/appendAudio", sound)
        .await
        .unwrap_err();
    assert_eq!(refused["message"], "there is no such dictation");
    let which = json!({"dictationId": id});
    one.request("dictation/finish", which.clone())
        .await
        .unwrap();
    let told = one
        .until(|line| line["method"] == "dictation/completed")
        .await;
    let words = json!({"dictationId": id, "settled": "so far", "guess": "1"});
    assert!(
        told.iter()
            .any(|line| line["method"] == "dictation/updated" && line["params"] == words),
        "{told:?}"
    );
    let text = json!({"dictationId": id, "text": "1 sounds"});
    assert_eq!(told.last().unwrap()["params"], text);

    // The other heard nothing of it, and may begin once this client is gone.
    let began = one.request("dictation/start", json!({})).await;
    assert!(began.is_ok(), "{began:?}");
    let refused = other
        .request("dictation/start", json!({}))
        .await
        .unwrap_err();
    assert_eq!(refused["message"], "another dictation is under way");
    drop(one);
    let deadline = Instant::now() + WAIT;
    while other.request("dictation/start", json!({})).await.is_err() {
        assert!(
            Instant::now() < deadline,
            "a client that left still dictates"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let heard = other.seen();
    let of_dictation = |line: &&Value| {
        let method = line["method"].as_str().unwrap_or_default();
        method == "dictation/updated" || method == "dictation/completed"
    };
    assert!(!heard.iter().any(|line| of_dictation(&line)), "{heard:?}");
    let told = std::fs::read_to_string(place.join("model.heard")).unwrap();
    assert!(
        told.contains(r#""names":["project"],"project":"Rainy Days""#),
        "{told}"
    );
    koda.stop().await;
}

/// A client that asks for a dictation and leaves without waiting for the answer has
/// none, and the next client can begin one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_leaves_as_its_dictation_begins_holds_up_nobody() {
    let _alone = DICTATION.lock().await;
    let files = json!([{"name": "model", "url": "", "size": 1, "sha256": ""}]);
    koda_config::runtime_env::set("KODA_DICTATION_FILES", files.to_string());
    let program = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-dictation.sh");
    koda_config::runtime_env::set("KODA_DICTATION_PROGRAM", program);
    let model = FakeLlmServer::spawn().await;
    let dir = tempfile::tempdir().unwrap();
    let config_file = args(dir.path()).config_file;
    let place = config_file.path().parent().unwrap().join("dictation");
    std::fs::create_dir_all(&place).unwrap();
    std::fs::write(place.join("model"), "m").unwrap();
    let koda = Server::start_in_with(dir.path(), config(&model), Options::default()).await;
    for _ in 0..10 {
        let mut one = Client::ready(&koda).await;
        one.send_request("dictation/start", json!({})).await;
        drop(one);
        let mut other = Client::ready(&koda).await;
        let deadline = Instant::now() + WAIT;
        while let Err(why) = other.request("dictation/start", json!({})).await {
            assert!(Instant::now() < deadline, "{why}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    koda.stop().await;
}

/// A server that nobody uses stays until the model for dictation has come, and then
/// ends as it would have.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_server_ends_after_its_download_and_not_during_it() {
    let _alone = DICTATION.lock().await;
    let files = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/model.bin", files.local_addr().unwrap());
    let (go, wait) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let (mut stream, _) = files.accept().await.unwrap();
        let _ = stream.read(&mut [0; 4096]).await;
        let head = b"HTTP/1.1 200 OK\r\ncontent-length: 7\r\nconnection: close\r\n\r\na ";
        stream.write_all(head).await.unwrap();
        wait.await.unwrap();
        // Gone, if the server ended.
        let _ = stream.write_all(b"model").await;
    });
    let file = json!([{
        "name": "model.bin", "url": url, "size": 7,
        "sha256": "97ff8a35544dcf40ad84047074439dd6aa3a0be469ea578a1b1c017d939ec61c",
    }]);
    koda_config::runtime_env::set("KODA_DICTATION_FILES", file.to_string());
    koda_config::runtime_env::set("KODA_DICTATION_PROGRAM", "/bin/cat");
    let model = FakeLlmServer::spawn().await;
    let dir = tempfile::tempdir().unwrap();
    let idle = Duration::from_millis(50);
    let options = Options {
        idle_exit: Some(idle),
        ..Options::default()
    };
    let koda = Server::start_in_with(dir.path(), config(&model), options).await;
    let mut client = Client::ready(&koda).await;
    let begun = client.request("dictation/model/download", json!({})).await;
    assert_eq!(begun.unwrap()["model"]["state"], "downloading");
    let refused = client.request("serve/stop", json!({"ifIdle": true})).await;
    let why = json!("the model for dictation is being downloaded");
    assert_eq!(refused.unwrap()["reason"], why);
    drop(client);
    // Many times as long as it stays for nobody: had it ended, no model would come.
    tokio::time::sleep(idle * 10).await;
    go.send(()).unwrap();
    let ended = tokio::time::timeout(WAIT, koda.served).await;
    ended.expect("it ends").unwrap().unwrap();
    let config_file = args(dir.path()).config_file;
    let place = config_file.path().parent().unwrap().join("dictation");
    assert!(place.join("model.bin").exists(), "the model came first");
}
