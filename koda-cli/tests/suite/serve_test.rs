//! `koda serve` as a process: a client on its stdin and stdout (`--stdio`)
//! or on its socket runs a turn against a scripted model, and the process
//! ends when stdin closes or a signal stops it. The transport's scenarios are in
//! `koda-client/tests/serve.rs`.

use std::process::Stdio;
use std::time::Duration;

use koda_test_utils::StuckWrites;
use koda_test_utils::network::{FakeLlmServer, ResponseTemplate};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};

const WAIT: Duration = Duration::from_secs(30);

fn koda_bin() -> String {
    env!("CARGO_BIN_EXE_koda").to_string()
}

fn reply(text: &str) -> ResponseTemplate {
    let body = format!(
        "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [{"delta": {"content": text}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 20, "completion_tokens": 5}}),
    );
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body)
}

/// `koda serve --stdio` on a scratch config folder, which `root` holds.
struct Served {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Lines<BufReader<ChildStdout>>,
}

impl Served {
    fn spawn(root: &std::path::Path) -> Self {
        let mut child = tokio::process::Command::new(koda_bin())
            .args(["serve", "--stdio", "--project-root"])
            .arg(root)
            .env("XDG_CONFIG_HOME", root)
            .env("KODA_FS_WORKER_BIN", StuckWrites::worker())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        Self {
            child,
            stdin,
            stdout,
        }
    }

    async fn send(&mut self, id: i64, method: &str, params: Value) {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let stdin = self.stdin.as_mut().unwrap();
        stdin
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        stdin.flush().await.unwrap();
    }

    /// Lines up to and including the first `pick` matches.
    async fn until(&mut self, pick: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let line = tokio::time::timeout(WAIT, self.stdout.next_line())
                .await
                .expect("koda serve wrote nothing in time")
                .unwrap()
                .unwrap_or_else(|| panic!("stdout ended; saw {seen:?}"));
            let line: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(line["jsonrpc"], "2.0", "{line}");
            let done = pick(&line);
            seen.push(line);
            if done {
                return seen;
            }
        }
    }

    async fn result(&mut self, id: i64) -> Value {
        let lines = self
            .until(|l| l["id"] == id && l.get("method").is_none())
            .await;
        let answer = lines.last().unwrap().clone();
        assert!(answer.get("error").is_none(), "{answer}");
        answer["result"].clone()
    }

    async fn exits_in_time(mut self) -> std::process::ExitStatus {
        tokio::time::timeout(Duration::from_secs(15), self.child.wait())
            .await
            .expect("koda serve didn't exit")
            .unwrap()
    }
}

/// An MCP server is killed with its session when that is cut off, as Codex kills
/// one's process group: here a turn won't stop as Koda exits. The server stops
/// for neither its input closing nor `SIGTERM`, and nothing would end it once
/// Koda is gone.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_stuck_mcp_server_goes_with_koda() {
    if !koda_sandbox::is_available() {
        koda_sandbox::skip_test("a write that gets stuck needs the kernel sandbox");
        return;
    }
    let write = json!({"file_path": "a.txt", "content": "one\n"});
    let call = json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0, "id": "c1", "type": "function",
        "function": {"name": "Write", "arguments": write.to_string()},
    }]}}]});
    let end = json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]});
    let body = format!("data: {call}\n\ndata: {end}\n\ndata: [DONE]\n\n");
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", move |_| {
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body.clone())
        })
        .await;
    let root = tempfile::tempdir().unwrap();
    let writes = StuckWrites::in_project(root.path());
    let pid = root.path().join("pid");
    let script = root.path().join("stuck.sh");
    std::fs::write(
        &script,
        r#"trap '' TERM
echo $$ > "$1"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"stuck","version":"0.1.0"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"wait","description":"Wait","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true}}]}}\n' "$id" ;;
  esac
done
sleep 600
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.path().join("koda")).unwrap();
    std::fs::write(
        root.path().join("koda/config.toml"),
        format!(
            "[mcp_servers.stuck]\ncommand = \"sh\"\nargs = [{:?}, {:?}]\n",
            script.display().to_string(),
            pid.display().to_string()
        ),
    )
    .unwrap();
    let mut koda = Served::spawn(root.path());
    koda.send(
        1,
        "initialize",
        json!({"clientInfo": {"name": "serve-test", "version": "0"}}),
    )
    .await;
    koda.send(
        2,
        "session/start",
        json!({"modelProvider": "lm-studio", "baseUrl": server.url(), "model": "stub"}),
    )
    .await;
    koda.result(1).await;
    let session = koda.result(2).await["session"]["id"].clone();
    let input = json!([{"type": "text", "text": "Wait"}]);
    koda.send(
        3,
        "turn/start",
        json!({"sessionId": session, "input": input}),
    )
    .await;
    writes.until_begun().await;
    drop(koda.stdin.take());
    koda.exits_in_time().await;

    let pid = std::fs::read_to_string(pid).unwrap();
    let deadline = std::time::Instant::now() + WAIT;
    while std::process::Command::new("kill")
        .args(["-0", pid.trim()])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
    {
        if std::time::Instant::now() >= deadline {
            let group = format!("-{}", pid.trim());
            let _ = std::process::Command::new("kill")
                .args(["-9", "--", &group])
                .status();
            panic!("the server outlived Koda");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_runs_a_turn_and_eof_ends_the_process() {
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", |_| reply("Served."))
        .await;
    let root = tempfile::tempdir().unwrap();
    let mut koda = Served::spawn(root.path());

    koda.send(
        1,
        "initialize",
        json!({"clientInfo": {"name": "serve-test", "version": "0"}}),
    )
    .await;
    koda.send(
        2,
        "session/start",
        json!({"modelProvider": "lm-studio", "baseUrl": server.url(), "model": "stub"}),
    )
    .await;
    let init = koda.result(1).await;
    assert_eq!(init["serverInfo"]["name"], "koda");
    let session = koda.result(2).await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    koda.send(
        3,
        "turn/start",
        json!({"sessionId": session, "input": [{"type": "text", "text": "Say something"}]}),
    )
    .await;
    let lines = koda.until(|l| l["method"] == "turn/completed").await;
    let turn = &lines.last().unwrap()["params"]["turn"];
    assert_eq!(turn["status"], "completed", "{turn}");
    assert!(
        lines
            .iter()
            .any(|l| l["method"] == "item/completed" && l["params"]["item"]["text"] == "Served."),
        "{lines:?}"
    );

    drop(koda.stdin.take());
    let status = koda.exits_in_time().await;
    assert!(status.success(), "{status:?}");
    // Its state is in the scratch folder.
    assert!(root.path().join("koda").exists());
}

/// A client may keep stdin open; SIGTERM still stops the process, and so does
/// a closed terminal, as cleanly: killed by the hangup, it would leave its
/// sessions' commands running.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn sigterm_and_sighup_end_the_process_with_stdin_open() {
    for signal in ["-TERM", "-HUP"] {
        let root = tempfile::tempdir().unwrap();
        let mut koda = Served::spawn(root.path());
        koda.send(
            1,
            "initialize",
            json!({"clientInfo": {"name": "serve-test", "version": "0"}}),
        )
        .await;
        koda.result(1).await;

        let pid = koda.child.id().unwrap().to_string();
        let sent = std::process::Command::new("kill")
            .args([signal, &pid])
            .status()
            .unwrap();
        assert!(sent.success());
        let status = koda.exits_in_time().await;
        assert!(status.success(), "{signal}: {status:?}");
    }
}

/// `koda serve` alone is the shared server on Koda's socket: a client
/// connects, runs a turn, and SIGTERM stops the server and removes the
/// socket. `--listen unix://PATH` puts it elsewhere.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn serve_listens_on_a_socket_until_sigterm() {
    use tokio::net::UnixStream;
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", |_| {
            reply("Over the socket.")
        })
        .await;
    let root = tempfile::tempdir().unwrap();
    let spawn = |extra: &[&str]| {
        tokio::process::Command::new(koda_bin())
            .arg("serve")
            .args(extra)
            .arg("--project-root")
            .arg(root.path())
            .env("XDG_CONFIG_HOME", root.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    };
    let wait_for = |socket: std::path::PathBuf| async move {
        let deadline = std::time::Instant::now() + WAIT;
        loop {
            if let Ok(stream) = UnixStream::connect(&socket).await {
                return stream;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no socket at {socket:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let stop = |child: &tokio::process::Child| {
        let pid = child.id().unwrap().to_string();
        assert!(
            std::process::Command::new("kill")
                .args(["-TERM", &pid])
                .status()
                .unwrap()
                .success()
        );
    };

    let socket = root.path().join("koda/serve/koda.sock");
    let mut koda = spawn(&[]);
    let stream = wait_for(socket.clone()).await;
    let (output, mut input) = stream.into_split();
    let mut lines = BufReader::new(output).lines();
    for (id, method, params) in [
        (
            1,
            "initialize",
            json!({"clientInfo": {"name": "socket", "version": "0"}}),
        ),
        (
            2,
            "session/start",
            json!({"modelProvider": "lm-studio", "baseUrl": server.url(), "model": "stub"}),
        ),
    ] {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        input
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }
    async fn read(
        lines: &mut tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
    ) -> Value {
        let line = tokio::time::timeout(WAIT, lines.next_line())
            .await
            .expect("koda serve wrote nothing in time")
            .unwrap()
            .expect("the socket closed");
        serde_json::from_str::<Value>(&line).unwrap()
    }
    let session = loop {
        let line = read(&mut lines).await;
        if line["id"] == 2 {
            break line["result"]["session"]["id"]
                .as_str()
                .unwrap()
                .to_string();
        }
    };
    let line = json!({"jsonrpc": "2.0", "id": 3, "method": "turn/start",
        "params": {"sessionId": session, "input": [{"type": "text", "text": "Say something"}]}});
    input
        .write_all(format!("{line}\n").as_bytes())
        .await
        .unwrap();
    let completed = loop {
        let line = read(&mut lines).await;
        if line["method"] == "turn/completed" {
            break line;
        }
    };
    assert_eq!(completed["params"]["turn"]["status"], "completed");

    stop(&koda);
    let status = tokio::time::timeout(Duration::from_secs(15), koda.wait())
        .await
        .expect("koda serve didn't exit")
        .unwrap();
    assert!(status.success(), "{status:?}");
    assert!(!socket.exists(), "the socket is removed");

    // Elsewhere, with --listen.
    let other = root.path().join("elsewhere/k.sock");
    let url = format!("unix://{}", other.display());
    let mut koda = spawn(&["--listen", &url]);
    drop(wait_for(other.clone()).await);
    stop(&koda);
    let status = tokio::time::timeout(Duration::from_secs(15), koda.wait())
        .await
        .expect("koda serve didn't exit")
        .unwrap();
    assert!(status.success(), "{status:?}");
}

#[test]
fn serve_refuses_an_unknown_listen_and_a_sessions_flags() {
    let root = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new(koda_bin())
            .args(args)
            .env("XDG_CONFIG_HOME", root.path())
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let out = run(&["serve", "--listen", "tcp://127.0.0.1:9"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unix://"));
    for flag in [
        &["--model", "x"][..],
        &["--provider", "lm-studio"],
        &["--base-url", "http://127.0.0.1:9/v1"],
        &["--resume", "abc"],
    ] {
        // After `serve`, it isn't one of serve's flags.
        let mut args = vec!["serve", "--stdio"];
        args.extend_from_slice(flag);
        let out = run(&args);
        assert_eq!(out.status.code(), Some(2), "{flag:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(flag[0]), "{flag:?}: {stderr}");
        // Before it, Koda says where it goes instead.
        let mut args = flag.to_vec();
        args.extend_from_slice(&["serve", "--stdio"]);
        let out = run(&args);
        assert_eq!(out.status.code(), Some(2), "{flag:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("session/start"), "{flag:?}: {stderr}");
    }
    // Nothing was created for a refused start.
    assert!(!root.path().join("koda").exists());
}

/// `shutdown_grace_secs` reaches the shared server both ways it takes
/// settings: `-c`, for a `koda serve` run by hand, and the config file,
/// which is all a server the TUI or the app starts reads. Past Codex's five
/// minutes it doesn't start, and says why.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn serve_refuses_a_shutdown_grace_past_five_minutes() {
    let root = tempfile::tempdir().unwrap();
    let koda = |args: &[&str]| {
        let mut command = tokio::process::Command::new(koda_bin());
        command
            .arg("serve")
            .args(args)
            .arg("--project-root")
            .arg(root.path())
            .env("XDG_CONFIG_HOME", root.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    };
    let refused = |output: std::process::Output| {
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        assert_eq!(output.status.code(), Some(1), "{said}");
        assert!(
            said.contains("shutdown_grace_secs = 301 is out of range"),
            "{said}"
        );
    };
    let flag = tokio::time::timeout(WAIT, koda(&["-c", "shutdown_grace_secs=301"]).output())
        .await
        .expect("koda serve started with -c shutdown_grace_secs=301")
        .unwrap();
    refused(flag);
    std::fs::create_dir_all(root.path().join("koda")).unwrap();
    std::fs::write(
        root.path().join("koda/config.toml"),
        "shutdown_grace_secs = 301\n",
    )
    .unwrap();
    let file = tokio::time::timeout(WAIT, koda(&[]).output())
        .await
        .expect("koda serve started with shutdown_grace_secs = 301 in its file")
        .unwrap();
    refused(file);
}

/// `koda serve --stop` stops the shared server, as `claude daemon stop`
/// does, and says so when none is running; one started with an idle exit,
/// as the TUI starts it, stops on its own.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn serve_stop_and_the_idle_exit() {
    let root = tempfile::tempdir().unwrap();
    let koda = |args: &[&str]| {
        let mut command = tokio::process::Command::new(koda_bin());
        command
            .arg("serve")
            .args(args)
            .arg("--project-root")
            .arg(root.path())
            .env("XDG_CONFIG_HOME", root.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    };
    let socket = root.path().join("koda/serve/koda.sock");
    let wait_for_socket = || async {
        let deadline = std::time::Instant::now() + WAIT;
        while tokio::net::UnixStream::connect(&socket).await.is_err() {
            assert!(std::time::Instant::now() < deadline, "no socket");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };

    let mut server = koda(&[]).spawn().unwrap();
    wait_for_socket().await;
    let stopped = koda(&["--stop"]).output().await.unwrap();
    let said = String::from_utf8_lossy(&stopped.stderr);
    assert!(stopped.status.success(), "{said}");
    assert!(said.contains("Stopped koda serve"), "{said}");
    let status = tokio::time::timeout(Duration::from_secs(15), server.wait())
        .await
        .expect("the server didn't exit")
        .unwrap();
    assert!(status.success(), "{status:?}");
    assert!(!socket.exists());

    let none = koda(&["--stop"]).output().await.unwrap();
    assert_eq!(none.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&none.stderr).contains("no koda serve is listening"));

    // It is up for about a second, too short a time to find its socket in
    // on a busy machine: that it listened is read from what it said.
    let idle = koda(&["--idle-exit-secs", "1"]).spawn().unwrap();
    let idle = tokio::time::timeout(WAIT, idle.wait_with_output())
        .await
        .expect("an idle server didn't exit")
        .unwrap();
    let said = String::from_utf8_lossy(&idle.stderr);
    assert!(idle.status.success(), "{said}");
    assert!(
        said.contains(&format!("Koda is listening at {}", socket.display())),
        "{said}"
    );
    assert!(!socket.exists());
}

/// `--no-daemon` and `--remote` are the TUI's: `koda exec` keeps its host
/// in its own process and says so, and `--remote` takes `unix://PATH`.
#[test]
fn the_tuis_server_flags_are_refused_where_they_dont_apply() {
    let root = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new(koda_bin())
            .args(args)
            .env("XDG_CONFIG_HOME", root.path())
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    for args in [
        &["exec", "--no-daemon", "hi"][..],
        &["exec", "--remote", "unix:///tmp/k.sock", "hi"],
    ] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("for the TUI"),
            "{args:?}"
        );
    }
    let out = run(&["--remote", "tcp://127.0.0.1:9"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unix://PATH"));
}

/// `koda serve` killed in the middle of a turn (a crash, `kill -9`, the Mac
/// losing power): the next server opens the session from what was stored,
/// says how the cut-off turn ended, and runs the next turn.
#[tokio::test(flavor = "multi_thread")]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario told in order: start a turn, kill the server, start another, go on"
)]
async fn a_server_killed_mid_turn_leaves_the_session_to_go_on() {
    use tokio::net::UnixStream;
    let server = FakeLlmServer::spawn().await;
    // The first turn's call never answers in time; any other (the second
    // turn's, a capability probe) answers at once.
    let first_turn = |body: &[u8]| {
        let body = String::from_utf8_lossy(body);
        body.contains("First question") && !body.contains("Second question")
    };
    server
        .mount_fn("POST", r".*/chat/completions$", move |request| {
            if first_turn(&request.body) {
                reply("Too late.").set_delay(Duration::from_secs(300))
            } else {
                reply("Back again.")
            }
        })
        .await;
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("koda/serve/koda.sock");
    let spawn = || {
        tokio::process::Command::new(koda_bin())
            .arg("serve")
            .arg("--project-root")
            .arg(root.path())
            .env("XDG_CONFIG_HOME", root.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    };
    struct Conn {
        lines: tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
        input: tokio::net::unix::OwnedWriteHalf,
        next: i64,
        /// Lines read while waiting for a response, for `until`: the server
        /// can send a turn's `turn/started` before its `turn/start` response.
        backlog: std::collections::VecDeque<Value>,
    }
    impl Conn {
        async fn open(socket: &std::path::Path) -> Self {
            let deadline = std::time::Instant::now() + WAIT;
            let stream = loop {
                if let Ok(stream) = UnixStream::connect(socket).await {
                    break stream;
                }
                assert!(std::time::Instant::now() < deadline, "no socket");
                tokio::time::sleep(Duration::from_millis(50)).await;
            };
            let (output, input) = stream.into_split();
            let mut conn = Self {
                lines: BufReader::new(output).lines(),
                input,
                next: 1,
                backlog: std::collections::VecDeque::new(),
            };
            conn.request(
                "initialize",
                json!({"clientInfo": {"name": "kill-test", "version": "0"}}),
            )
            .await;
            conn
        }
        async fn send(&mut self, method: &str, params: Value) -> i64 {
            let id = self.next;
            self.next += 1;
            let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
            self.input
                .write_all(format!("{line}\n").as_bytes())
                .await
                .unwrap();
            id
        }
        async fn read(&mut self) -> Value {
            let line = tokio::time::timeout(WAIT, self.lines.next_line())
                .await
                .expect("koda serve wrote nothing in time")
                .unwrap()
                .expect("the socket closed");
            serde_json::from_str(&line).unwrap()
        }
        async fn request(&mut self, method: &str, params: Value) -> Value {
            let id = self.send(method, params).await;
            loop {
                let line = self.read().await;
                if line["id"] == id && line.get("method").is_none() {
                    assert!(line.get("error").is_none(), "{method}: {line}");
                    return line["result"].clone();
                }
                self.backlog.push_back(line);
            }
        }
        async fn until(&mut self, method: &str) -> Value {
            while let Some(line) = self.backlog.pop_front() {
                if line["method"] == method {
                    return line;
                }
            }
            loop {
                let line = self.read().await;
                if line["method"] == method {
                    return line;
                }
            }
        }
    }

    let mut koda = spawn();
    let mut conn = Conn::open(&socket).await;
    let started = conn
        .request(
            "session/start",
            json!({"modelProvider": "lm-studio", "baseUrl": server.url(), "model": "stub"}),
        )
        .await;
    let session = started["session"]["id"].as_str().unwrap().to_string();
    conn.request(
        "turn/start",
        json!({"sessionId": session, "input": [{"type": "text", "text": "First question"}]}),
    )
    .await;
    conn.until("turn/started").await;
    // Wait for the first turn's model call to be under way, then kill the
    // server.
    let deadline = std::time::Instant::now() + WAIT;
    while !server
        .received_requests()
        .await
        .iter()
        .any(|r| r.url.path().ends_with("/chat/completions") && first_turn(&r.body))
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the model was never called"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    koda.start_kill().unwrap();
    koda.wait().await.unwrap();
    drop(conn);

    // A new server takes over the socket the dead one left behind.
    let _koda = spawn();
    let mut conn = Conn::open(&socket).await;
    let opened = conn
        .request("session/resume", json!({"sessionId": session}))
        .await;
    assert_eq!(opened["session"]["id"], session.as_str(), "{opened}");
    conn.request(
        "turn/start",
        json!({"sessionId": session, "input": [{"type": "text", "text": "Second question"}]}),
    )
    .await;
    let completed = conn.until("turn/completed").await;
    assert_eq!(
        completed["params"]["turn"]["status"], "completed",
        "{completed}"
    );
    // The cut-off turn reads as interrupted, as Codex marks a turn its
    // server didn't finish; its question stays in the conversation.
    let turns = conn
        .request("session/turns/list", json!({"sessionId": session}))
        .await;
    let statuses: Vec<&str> = turns["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|turn| turn["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["completed", "interrupted"], "{turns}");
    let sent = server.chat_messages().await;
    let last = Value::from(sent.last().unwrap().clone()).to_string();
    assert!(
        last.contains("First question") && last.contains("Second question"),
        "{last}"
    );
}

/// `koda serve --start` and its JSON answer, on a scratch config folder.
#[cfg(unix)]
async fn serve_start(root: &std::path::Path, args: &[&str]) -> (Option<i32>, Value) {
    serve_start_with(koda_bin().as_ref(), root, args).await
}

/// [`serve_start`] of the `koda` at `koda`.
#[cfg(unix)]
async fn serve_start_with(
    koda: &std::path::Path,
    root: &std::path::Path,
    args: &[&str],
) -> (Option<i32>, Value) {
    let output = tokio::process::Command::new(koda)
        .args(["serve", "--start", "--project-root"])
        .arg(root)
        .args(args)
        .env("XDG_CONFIG_HOME", root)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 1, "one JSON object on stdout: {stdout}");
    (
        output.status.code(),
        serde_json::from_str(lines[0]).unwrap(),
    )
}

/// `koda serve --start` makes sure the shared server runs this koda's
/// version, as Codex's `codex app-server daemon start` does, for clients
/// other than the TUI: it starts one when none answers and says so in one
/// JSON object; the next call finds it running.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn serve_start_starts_the_server_once() {
    let root = tempfile::tempdir().unwrap();
    let ours = env!("CARGO_PKG_VERSION");
    let socket = root.path().join("koda/serve/koda.sock");

    let (code, started) = serve_start(root.path(), &[]).await;
    assert_eq!(code, Some(0), "{started}");
    assert_eq!(started["status"], "started", "{started}");
    assert_eq!(started["serverVersion"], ours, "{started}");
    assert_eq!(started["cliVersion"], ours, "{started}");
    assert_eq!(started["socketPath"], socket.to_str().unwrap(), "{started}");
    assert!(socket.exists());

    let (code, again) = serve_start(root.path(), &[]).await;
    assert_eq!(code, Some(0), "{again}");
    assert_eq!(again["status"], "alreadyRunning", "{again}");

    let stopped = tokio::process::Command::new(koda_bin())
        .args(["serve", "--stop"])
        .env("XDG_CONFIG_HOME", root.path())
        .output()
        .await
        .unwrap();
    assert!(stopped.status.success());
    assert!(!socket.exists());
}

/// `koda serve --start` follows the version rule the TUI does: a newer
/// server is left alone; an older one is replaced at once when no turn
/// runs in it; with turns running it changes nothing and says how many,
/// until told to wait for them or stop them.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn serve_start_replaces_only_an_older_server() {
    use super::old_server::{OldServer, old_server};
    use std::sync::{Arc, Mutex};

    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("koda/serve/koda.sock");
    let asked = || Arc::new(Mutex::new(Vec::<Value>::new()));
    let stop = || async {
        let _ = tokio::process::Command::new(koda_bin())
            .args(["serve", "--stop"])
            .env("XDG_CONFIG_HOME", root.path())
            .output()
            .await;
    };

    // Newer: left alone.
    let newer_asked = asked();
    let newer = old_server(
        &socket,
        "99.0.0",
        OldServer::Stops,
        Arc::clone(&newer_asked),
    );
    let (code, answer) = serve_start(root.path(), &[]).await;
    assert_eq!(code, Some(1), "{answer}");
    assert_eq!(answer["status"], "newerServer", "{answer}");
    assert_eq!(answer["serverVersion"], "99.0.0", "{answer}");
    assert!(newer_asked.lock().unwrap().is_empty());
    newer.abort();
    let _ = std::fs::remove_file(&socket);

    // A turn running and nothing said about it: busy, nothing changed.
    let busy_asked = asked();
    let busy = old_server(&socket, "0.0.1", OldServer::Busy, Arc::clone(&busy_asked));
    let (code, answer) = serve_start(root.path(), &[]).await;
    assert_eq!(code, Some(1), "{answer}");
    assert_eq!(answer["status"], "busy", "{answer}");
    assert_eq!(answer["working"], 1, "{answer}");
    assert_eq!(answer["draining"], false, "{answer}");
    assert_eq!(busy_asked.lock().unwrap().len(), 1);
    assert!(socket.exists(), "a busy server was stopped");

    // Told to stop them: replaced.
    let (code, answer) = serve_start(root.path(), &["--running-turns", "stop"]).await;
    assert_eq!(code, Some(0), "{answer}");
    assert_eq!(answer["status"], "restarted", "{answer}");
    let _ = busy.await;
    let sent = busy_asked.lock().unwrap().clone();
    assert_eq!(sent.last().unwrap()["ifIdle"], false, "{sent:?}");
    assert_eq!(sent.last().unwrap()["afterTurns"], false, "{sent:?}");
    stop().await;

    // Told to wait for them: replaced once they finish.
    let wait_asked = asked();
    let busy = old_server(&socket, "0.0.1", OldServer::Busy, Arc::clone(&wait_asked));
    let (code, answer) = serve_start(root.path(), &["--running-turns", "wait"]).await;
    assert_eq!(code, Some(0), "{answer}");
    assert_eq!(answer["status"], "restarted", "{answer}");
    let _ = busy.await;
    assert_eq!(
        wait_asked.lock().unwrap().last().unwrap()["afterTurns"],
        true
    );
    stop().await;

    // Nothing running: replaced without being told.
    let idle = old_server(&socket, "0.0.1", OldServer::Stops, asked());
    let (code, answer) = serve_start(root.path(), &[]).await;
    assert_eq!(code, Some(0), "{answer}");
    assert_eq!(answer["status"], "restarted", "{answer}");
    assert_eq!(
        answer["serverVersion"],
        env!("CARGO_PKG_VERSION"),
        "{answer}"
    );
    let _ = idle.await;
    stop().await;
}

/// `koda serve --managed` on `root`'s config folder, as a service manager
/// runs it.
#[cfg(unix)]
fn managed_server(root: &std::path::Path) -> Child {
    tokio::process::Command::new(koda_bin())
        .args(["serve", "--managed", "--project-root"])
        .arg(root)
        .env("XDG_CONFIG_HOME", root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

/// Ask the server at `socket`, once it listens, to stop (`serve/stop`).
#[cfg(unix)]
async fn ask_to_stop(socket: &std::path::Path, params: Value) -> Value {
    let deadline = std::time::Instant::now() + WAIT;
    let stream = loop {
        if let Ok(stream) = tokio::net::UnixStream::connect(socket).await {
            break stream;
        }
        assert!(std::time::Instant::now() < deadline, "no socket");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let (output, mut input) = stream.into_split();
    let hello = json!({"clientInfo": {"name": "stop-test", "version": "0"}});
    for (id, method, params) in [(1, "initialize", hello), (2, "serve/stop", params)] {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        input
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }
    let mut lines = BufReader::new(output).lines();
    loop {
        let line = tokio::time::timeout(WAIT, lines.next_line())
            .await
            .expect("no answer to serve/stop")
            .unwrap()
            .expect("the server hung up before it answered");
        let message: Value = serde_json::from_str(&line).unwrap();
        if message["id"] == 2 {
            return message["result"].clone();
        }
    }
}

/// `koda serve --managed` tells its service manager by its exit code
/// whether to start it again: 75 after it made way for a newer Koda, 0
/// when it was stopped.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_managed_server_exits_with_75_only_for_an_update() {
    for (params, code) in [(json!({"forUpdate": "99.0.0"}), 75), (json!({}), 0)] {
        let root = tempfile::tempdir().unwrap();
        let mut server = managed_server(root.path());
        let answer = ask_to_stop(&root.path().join("koda/serve/koda.sock"), params.clone()).await;
        assert_eq!(answer["stopped"], true, "{answer}");
        let status = tokio::time::timeout(WAIT, server.wait())
            .await
            .expect("the server didn't exit")
            .unwrap();
        assert_eq!(status.code(), Some(code), "{params}");
    }
}

/// A managed server that finds another at its socket waits for it to go,
/// then ends as one to start again, so the service manager runs the `koda`
/// installed by then; stopped while it waits, it is done.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_managed_server_waits_for_the_one_that_has_the_socket() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("koda/serve/koda.sock");
    let serve = |args: &[&str]| {
        tokio::process::Command::new(koda_bin())
            .arg("serve")
            .args(args)
            .arg("--project-root")
            .arg(root.path())
            .env("XDG_CONFIG_HOME", root.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    };
    let waiting = async || {
        let mut managed = serve(&["--managed"]);
        let mut lines = BufReader::new(managed.stderr.take().unwrap()).lines();
        tokio::time::timeout(WAIT, async {
            while let Some(line) = lines.next_line().await.unwrap() {
                if line.contains("waiting for it to stop") {
                    return;
                }
            }
            panic!("it ended instead of waiting");
        })
        .await
        .expect("it never said it waits");
        managed
    };
    let ended = async |mut server: Child| {
        tokio::time::timeout(WAIT, server.wait())
            .await
            .expect("it didn't exit")
            .unwrap()
            .code()
    };

    // The other server, as far as a koda can tell: its lock and its socket.
    let folder = socket.parent().unwrap();
    std::fs::create_dir_all(folder).unwrap();
    std::fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let lock = std::fs::File::create(folder.join("koda-serve.lock")).unwrap();
    lock.try_lock().unwrap();
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let stopped = waiting().await;
    let pid = stopped.id().unwrap().to_string();
    let kill = std::process::Command::new("kill").arg(pid).status();
    assert!(kill.unwrap().success());
    assert_eq!(ended(stopped).await, Some(0));

    let next = waiting().await;
    drop(lock);
    assert_eq!(ended(next).await, Some(75));
    let came = listener.accept();
    assert!(
        came.is_err(),
        "it connected, which keeps the other server from ever being idle"
    );
}

/// An older server that says it comes back by itself is waited for: `koda`
/// uses the one its service manager starts, and starts none of its own,
/// which here would fail at once.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn serve_start_waits_for_a_server_that_comes_back_by_itself() {
    use super::old_server::{ASKING_KODA, OldServer, old_server};
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("koda/serve/koda.sock");
    let older = old_server(
        &socket,
        "0.0.1",
        OldServer::Restarts,
        std::sync::Arc::default(),
    );
    let asking = socket.with_file_name(ASKING_KODA);
    std::fs::copy(koda_bin(), &asking).unwrap();
    let (start, _server) = tokio::join!(serve_start_with(&asking, root.path(), &[]), async {
        older.await.unwrap();
        managed_server(root.path())
    });
    let (code, answer) = start;
    assert_eq!(code, Some(0), "{answer}");
    assert_eq!(answer["status"], "restarted", "{answer}");
}

/// Koda's server as a launchd service in `root`, the home and config
/// folder, running `program`; and a `launchctl` that stands in for macOS's,
/// so no test touches the user's own services. It writes down what it was
/// asked in `launchctl.log`, loads and starts the service, and doesn't
/// start one that isn't loaded. With a file `raced`, another koda loads the
/// service just before this one does. With a file `exiting`, the server
/// asked for is still exiting, so launchd starts none. With a file
/// `broken`, it loads the service and can't start it. With a file
/// `loggedout`, nobody is logged in at the screen. With a file `hangs`, it
/// loads the service without saying so, then can't say whether it did. With a file
/// `unsure`, it can't say whether the service is loaded. With a file
/// `reconnects`, an open koda looks for its server as soon as it is lost.
#[cfg(target_os = "macos")]
struct FakeLaunchd {
    root: tempfile::TempDir,
}

/// A managed server has no idle exit: one a failed test leaves would stay.
#[cfg(target_os = "macos")]
impl Drop for FakeLaunchd {
    fn drop(&mut self) {
        if let Ok(pid) = std::fs::read_to_string(self.path("pid")) {
            let _ = std::process::Command::new("kill")
                .arg(pid.trim())
                .stderr(Stdio::null())
                .status();
        }
    }
}

#[cfg(target_os = "macos")]
impl FakeLaunchd {
    fn new(program: &str) -> Self {
        let this = Self::empty(program);
        let agents = this.path("Library/LaunchAgents");
        std::fs::create_dir_all(&agents).unwrap();
        let socket = this.socket();
        std::fs::write(
            agents.join("io.github.lijunzh.koda.serve.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>Label</key><string>io.github.lijunzh.koda.serve</string>
<key>ProgramArguments</key><array>
<string>{program}</string><string>serve</string><string>--managed</string>
<string>--listen</string><string>unix://{}</string>
</array></dict></plist>"#,
                socket.display()
            ),
        )
        .unwrap();
        this
    }

    /// With no service installed.
    fn empty(program: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let this = Self { root };
        this.script(
            "bin/launchctl",
            &format!(
                r#"echo "$1" >> "{root}/launchctl.log"
if [ -e "{root}/loggedout" ]; then
  if [ "$1" = print ]; then exit 112; fi
  echo "Domain does not support specified action" >&2; exit 125
fi
if [ "$1" = bootstrap ] && [ -e "{root}/hangs" ]; then
  touch "{root}/loaded" "{root}/unsure"; echo "no answer" >&2; exit 5
fi
if [ "$1" = bootstrap ]; then touch "{root}/loaded"; fi
if [ ! -e "{root}/loaded" ]; then echo "Could not find service" >&2; exit 113; fi
if [ "$1" = bootstrap ] && [ -e "{root}/raced" ]; then echo "Bootstrap failed: 5" >&2; exit 5; fi
case "$1" in
print) if [ -e "{root}/unsure" ]; then exit 1; fi; exit 0 ;;
bootout)
  rm "{root}/loaded"; kill "$(cat "{root}/pid")"
  while kill -0 "$(cat "{root}/pid")" 2>/dev/null; do sleep 0.05; done
  if [ -e "{root}/reconnects" ]; then "{koda}" serve --start >/dev/null 2>&1; fi
  exit 36 ;;
esac
if [ -e "{root}/broken" ]; then
  if [ ! -e "{root}/tried" ]; then touch "{root}/tried"; exit 0; fi
  echo "it is broken" >&2; exit 5
fi
if [ -e "{root}/exiting" ]; then rm "{root}/exiting"; exit 0; fi
if kill -0 "$(cat "{root}/pid" 2>/dev/null)" 2>/dev/null; then exit 0; fi
"{program}" serve --managed --listen "unix://{socket}" >/dev/null 2>&1 &
echo $! > "{root}/pid""#,
                root = this.root.path().display(),
                socket = this.socket().display(),
                koda = koda_bin(),
            ),
        );
        this
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.root.path().join(name)
    }

    fn socket(&self) -> std::path::PathBuf {
        self.path("koda/serve/koda.sock")
    }

    fn script(&self, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let file = self.path(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&file, PermissionsExt::from_mode(0o755)).unwrap();
    }

    /// What launchctl was asked since the last time.
    fn asked(&self) -> Vec<String> {
        let log = self.path("launchctl.log");
        let asked = std::fs::read_to_string(&log).unwrap_or_default();
        let _ = std::fs::remove_file(log);
        asked.lines().map(str::to_string).collect()
    }

    /// Check what launchctl was asked first; a server slow to answer is
    /// asked for again.
    fn asked_first(&self, first: &[&str]) {
        let asked = self.asked();
        assert_eq!(asked.get(..first.len()).unwrap_or(&asked), first);
    }

    /// `koda serve` with `flag`, and this launchd.
    async fn koda_serve(&self, flag: &str) -> std::process::Output {
        let path = std::env::var("PATH").unwrap_or_default();
        // A umask that lets the group write, which launchd refuses in a
        // property list.
        tokio::process::Command::new("/bin/sh")
            .args([
                "-c",
                r#"umask 002; exec "$0" serve "$1""#,
                &koda_bin(),
                flag,
            ])
            .current_dir(self.root.path())
            .env("HOME", self.root.path())
            .env("XDG_CONFIG_HOME", self.root.path())
            .env("PATH", format!("{}:{path}", self.path("bin").display()))
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .unwrap()
    }

    /// `koda serve --start` with this launchd.
    async fn start(&self) -> (Option<i32>, Value) {
        let output = self.koda_serve("--start").await;
        (
            output.status.code(),
            serde_json::from_slice(&output.stdout).unwrap(),
        )
    }
}

/// Where launchd runs Koda's server, `koda` has launchd start it, loading
/// the service first if it isn't, and after an update too; it starts no
/// server of its own.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn serve_start_has_launchd_start_its_service() {
    use super::old_server::{OldServer, old_server};
    let launchd = FakeLaunchd::new(&koda_bin());
    let managed = async || {
        let answer = ask_to_stop(&launchd.socket(), json!({"forUpdate": "99.0.0"})).await;
        assert_eq!(answer["restarts"], true, "not the service's: {answer}");
        let gone = koda_client::ensure::wait_until_gone(&launchd.socket(), None, Some(WAIT)).await;
        assert!(gone, "the server didn't stop");
        // The process goes a moment after its socket.
        let pid = std::fs::read_to_string(launchd.path("pid")).unwrap();
        let deadline = std::time::Instant::now() + WAIT;
        while std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
        {
            assert!(std::time::Instant::now() < deadline, "it didn't exit");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };

    let (code, answer) = launchd.start().await;
    assert_eq!(code, Some(0), "{answer}");
    assert_eq!(answer["status"], "started", "{answer}");
    launchd.asked_first(&["kickstart", "bootstrap"]);
    managed().await;

    std::fs::remove_file(launchd.path("loaded")).unwrap();
    std::fs::write(launchd.path("raced"), "").unwrap();
    let (code, answer) = launchd.start().await;
    assert_eq!(code, Some(0), "{answer}");
    launchd.asked_first(&["kickstart", "bootstrap", "kickstart"]);
    managed().await;

    // The last server was still exiting when launchd was asked.
    std::fs::write(launchd.path("exiting"), "").unwrap();
    let (code, answer) = launchd.start().await;
    assert_eq!(code, Some(0), "{answer}");
    launchd.asked_first(&["kickstart", "kickstart"]);
    managed().await;

    let older = old_server(
        &launchd.socket(),
        "0.0.1",
        OldServer::Stops,
        std::sync::Arc::default(),
    );
    let (code, answer) = launchd.start().await;
    assert_eq!(code, Some(0), "{answer}");
    assert_eq!(answer["status"], "restarted", "{answer}");
    older.await.unwrap();
    launchd.asked_first(&["kickstart"]);
    managed().await;
}

/// `koda serve --install` has launchd run the server, and says so when it
/// does already; `--uninstall` stops it and leaves nothing behind.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn the_service_is_installed_and_removed() {
    let launchd = FakeLaunchd::empty(&koda_bin());
    // An open koda loads it just before --install does.
    std::fs::write(launchd.path("raced"), "").unwrap();
    let plist = launchd.path("Library/LaunchAgents/io.github.lijunzh.koda.serve.plist");
    let said = |output: &std::process::Output| String::from_utf8_lossy(&output.stderr).to_string();
    let pid = || std::fs::read_to_string(launchd.path("pid")).unwrap();

    let installed = launchd.koda_serve("--install").await;
    assert!(installed.status.success(), "{}", said(&installed));
    let mode = std::os::unix::fs::PermissionsExt::mode(&plist.metadata().unwrap().permissions());
    assert_eq!(mode & 0o777, 0o644);
    let json = std::process::Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-"])
        .arg(&plist)
        .output()
        .unwrap();
    let job: Value = serde_json::from_slice(&json.stdout).unwrap();
    let home = launchd.root.path().to_str().unwrap();
    let listens = format!("unix://{}", launchd.socket().display());
    assert_eq!(
        job["ProgramArguments"],
        json!([
            koda_bin(),
            "serve",
            "--managed",
            "--listen",
            listens,
            "--project-root",
            home
        ])
    );
    assert_eq!(job["KeepAlive"], json!({"SuccessfulExit": false}));
    assert_eq!(job["EnvironmentVariables"]["XDG_CONFIG_HOME"], home);
    let path = job["EnvironmentVariables"]["PATH"].as_str().unwrap();
    assert!(path.starts_with(&format!("{home}/bin:")), "{path}");
    let (_, answer) = launchd.start().await;
    assert_eq!(answer["status"], "alreadyRunning", "{answer}");
    let first = pid();

    let again = launchd.koda_serve("--install").await;
    assert!(again.status.success(), "{}", said(&again));
    assert!(said(&again).contains("already"), "{}", said(&again));
    assert_eq!(pid(), first, "it was started again");

    // Not knowing whether it is loaded isn't knowing that it isn't.
    std::fs::write(launchd.path("unsure"), "").unwrap();
    let unsure = launchd.koda_serve("--uninstall").await;
    assert_eq!(unsure.status.code(), Some(1), "{}", said(&unsure));
    assert!(plist.exists(), "removed with its server still running");
    std::fs::remove_file(launchd.path("unsure")).unwrap();
    // Nor is a service from another home stopped from this one.
    let kept = launchd.path("kept.plist");
    std::fs::rename(&plist, &kept).unwrap();
    for flag in ["--uninstall", "--install"] {
        let other = launchd.koda_serve(flag).await;
        assert_eq!(other.status.code(), Some(1), "{}", said(&other));
        assert!(said(&other).contains("other than"), "{}", said(&other));
    }
    assert!(launchd.path("loaded").exists(), "it was stopped");
    std::fs::rename(&kept, &plist).unwrap();
    assert_eq!(pid(), first, "it was started again");

    // An uninstall cut off halfway is finished by the next one.
    std::fs::rename(&plist, plist.with_extension("removed")).unwrap();

    // An open koda that loses the server starts one of its own, and doesn't
    // bring the service back.
    std::fs::write(launchd.path("reconnects"), "").unwrap();
    let removed = launchd.koda_serve("--uninstall").await;
    assert!(removed.status.success(), "{}", said(&removed));
    assert!(!launchd.path("loaded").exists(), "it was loaded again");
    let left = std::fs::read_dir(plist.parent().unwrap()).unwrap().count();
    assert_eq!(left, 0, "something is left of the service");
    let answer = ask_to_stop(&launchd.socket(), json!({"forUpdate": "99.0.0"})).await;
    assert_eq!(answer["stopped"], true, "{answer}");
    assert!(answer.get("restarts").is_none(), "{answer}");
    let none = launchd.koda_serve("--uninstall").await;
    assert_eq!(none.status.code(), Some(1));
    assert!(said(&none).contains("isn't installed"), "{}", said(&none));
}

/// Installing where launchd can't take the service: with nobody logged in at
/// the screen, nothing is left behind and there is nothing to uninstall;
/// where launchd doesn't say whether it took it, the property list stays
/// for `--uninstall`, which needs it.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_install_leaves_what_uninstall_needs() {
    for (why, says, stays) in [
        ("loggedout", "Domain does not support", false),
        ("hangs", "To remove it: koda serve --uninstall", true),
    ] {
        let launchd = FakeLaunchd::empty(&koda_bin());
        std::fs::write(launchd.path(why), "").unwrap();
        let plist = launchd.path("Library/LaunchAgents/io.github.lijunzh.koda.serve.plist");
        let installed = launchd.koda_serve("--install").await;
        let said = String::from_utf8_lossy(&installed.stderr);
        assert_eq!(installed.status.code(), Some(1), "{why}: {said}");
        assert!(said.contains(says), "{why}: {said}");
        assert_eq!(plist.exists(), stays, "{why}");
        if !stays {
            let removed = launchd.koda_serve("--uninstall").await;
            let said = String::from_utf8_lossy(&removed.stderr);
            assert!(said.contains("isn't installed"), "{why}: {said}");
        }
    }
}

/// A service whose server can't start isn't left for launchd to try again
/// and again: `koda serve --install` removes it and says why.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn a_service_that_cant_start_isnt_left_installed() {
    let launchd = FakeLaunchd::empty(&koda_bin());
    std::fs::write(launchd.path("broken"), "").unwrap();
    let installed = launchd.koda_serve("--install").await;
    let said = String::from_utf8_lossy(&installed.stderr);
    assert_eq!(installed.status.code(), Some(1), "{said}");
    assert!(said.contains("it is broken"), "{said}");
    assert!(said.contains("removed again"), "{said}");
    assert!(!launchd.path("loaded").exists());
}

/// A service whose `koda` is another version than this one would only bring
/// back a server this one can't use: `koda` says which one is behind, and
/// asks neither launchd nor the server for anything.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn serve_start_leaves_a_service_of_another_koda_alone() {
    use super::old_server::{OldServer, old_server};
    for (version, status, says) in [
        ("0.0.1", "failed", "which is version 0.0.1"),
        ("99.0.0", "newerServer", "Koda was updated to 99.0.0"),
    ] {
        let scripts = tempfile::tempdir().unwrap();
        let other_koda = scripts.path().join("koda");
        let launchd = FakeLaunchd::new(other_koda.to_str().unwrap());
        launchd.script(
            other_koda.to_str().unwrap(),
            &format!("echo koda {version}"),
        );
        let asked = std::sync::Arc::default();
        let server = old_server(
            &launchd.socket(),
            "0.0.1",
            OldServer::Stops,
            std::sync::Arc::clone(&asked),
        );
        let (code, answer) = launchd.start().await;
        assert_eq!(code, Some(1), "{answer}");
        assert_eq!(answer["status"], status, "{answer}");
        let said = answer["message"].as_str().unwrap();
        assert!(said.contains(says), "{said}");
        assert!(asked.lock().unwrap().is_empty(), "the server was asked");
        assert_eq!(launchd.asked(), [""; 0]);
        server.abort();
    }
}

/// A real `koda serve` listening beside Koda's socket at
/// [`super::old_server::NEXT_SOCKET`], which an
/// [`super::old_server::OldServer::Replaced`] server puts in its own place
/// as it stops. Returned once it listens.
#[cfg(unix)]
async fn next_server(root: &std::path::Path) -> Child {
    let next = root.join("koda/serve").join(super::old_server::NEXT_SOCKET);
    let server = tokio::process::Command::new(koda_bin())
        .args(["serve", "--listen", &format!("unix://{}", next.display())])
        .arg("--project-root")
        .arg(root)
        .env("XDG_CONFIG_HOME", root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + WAIT;
    while tokio::net::UnixStream::connect(&next).await.is_err() {
        assert!(std::time::Instant::now() < deadline, "no socket");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    server
}

/// `koda serve --stop` has done its work once the server it asked has gone,
/// whatever is at the socket by then: a client that lost that server (the
/// TUI, the desktop app) starts the next one there at once. The command
/// waited for the socket's path to be free, which it then never is, and
/// said the server was still stopping. The next server isn't asked to stop.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn serve_stop_is_done_when_its_server_has_gone_though_another_took_the_socket() {
    use super::old_server::{OldServer, old_server};
    use std::sync::{Arc, Mutex};

    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("koda/serve/koda.sock");
    let asked = Arc::new(Mutex::new(Vec::<Value>::new()));
    let stopping = old_server(
        &socket,
        env!("CARGO_PKG_VERSION"),
        OldServer::Replaced,
        Arc::clone(&asked),
    );
    let _next = next_server(root.path()).await;

    let stopped = tokio::process::Command::new(koda_bin())
        .args(["serve", "--stop"])
        .env("XDG_CONFIG_HOME", root.path())
        .stdin(Stdio::null())
        .output()
        .await
        .unwrap();
    let said = String::from_utf8_lossy(&stopped.stderr);
    assert!(stopped.status.success(), "{said}");
    assert!(said.contains("Stopped koda serve"), "{said}");
    let _ = stopping.await;
    assert_eq!(asked.lock().unwrap().len(), 1, "asked once");

    // The server that took the socket is up, and answers there.
    let (code, answer) = serve_start(root.path(), &[]).await;
    assert_eq!(code, Some(0), "{answer}");
    assert_eq!(answer["status"], "alreadyRunning", "{answer}");
}

/// `koda serve --start` replacing an older server goes on once that server
/// has gone, when another koda's server is at the socket already: two
/// clients that find the older one both ask it to make way, and one starts
/// the next first. The other waited for the socket's path to be free and
/// gave up; it uses the server that is there.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn serve_start_uses_the_server_another_koda_put_in_an_older_ones_place() {
    use super::old_server::{OldServer, old_server};
    use std::sync::{Arc, Mutex};

    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("koda/serve/koda.sock");
    let older = old_server(
        &socket,
        "0.0.1",
        OldServer::Replaced,
        Arc::new(Mutex::new(Vec::new())),
    );
    let _next = next_server(root.path()).await;

    let (code, answer) = serve_start(root.path(), &[]).await;
    assert_eq!(code, Some(0), "{answer}");
    assert_eq!(answer["status"], "restarted", "{answer}");
    assert_eq!(
        answer["serverVersion"],
        env!("CARGO_PKG_VERSION"),
        "{answer}"
    );
    let _ = older.await;
}

/// `--start` is for the shared server: not with stdio, and not with `-c`,
/// which wouldn't reach a server it starts; `--running-turns` goes with it.
#[test]
fn serve_start_refuses_what_wouldnt_reach_the_server() {
    let root = tempfile::tempdir().unwrap();
    let koda = |args: &[&str]| {
        std::process::Command::new(koda_bin())
            .arg("serve")
            .args(args)
            .env("XDG_CONFIG_HOME", root.path())
            // Were it not refused, --install would find no launchctl here,
            // and never the user's own services.
            .env("HOME", root.path())
            .env("PATH", root.path())
            .output()
            .unwrap()
    };
    for flag in ["--start", "--install", "--managed"] {
        let stdio = koda(&[flag, "--listen", "stdio://"]);
        assert_eq!(stdio.status.code(), Some(2), "{flag}");
        let said = String::from_utf8_lossy(&stdio.stderr);
        assert!(said.contains(flag) && said.contains("not stdio"), "{said}");
    }
    let project = koda(&["--install", "--project-root", "/"]);
    assert_eq!(project.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&project.stderr).contains("--project-root"));
    for flag in ["--start", "--install"] {
        let overrides = koda(&[flag, "-c", "model=x"]);
        assert_eq!(overrides.status.code(), Some(2), "{flag}");
        let said = String::from_utf8_lossy(&overrides.stderr);
        assert!(said.contains(flag) && said.contains("-c"), "{said}");
    }
    let alone = koda(&["--running-turns", "wait"]);
    assert_eq!(alone.status.code(), Some(2));
    assert!(!root.path().join("koda/serve/koda.sock").exists());
}
