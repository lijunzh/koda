//! The real TUI on a real pseudo-terminal, for what only shows up end to end.
//!
//! These run the `koda` binary on a pty and type at it the way a user does.
//! What needs no terminal (keys and slash commands reaching the host, what is
//! drawn) is tested in process instead, in `koda-tui/src/tui_tests.rs`: about
//! fifteen times faster. Tests are moving there; a new one goes there unless
//! it needs the real terminal, the process or the shared server.
#![cfg(unix)]

use koda_test_utils::network::{FakeLlmServer, Request, ResponseTemplate};
use koda_test_utils::openai::sse;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{FromRawFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::old_server::{OldServer, old_server};

/// Text the composer shows when it is empty and the TUI is idle.
const IDLE_HINT: &str = "Type a message";

/// A 1x1 PNG, for the image tests.
const RED_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// The prompt while a turn runs. It is drawn until the turn loop is done,
/// which can be after the turn's last words are on screen.
const BUSY_PROMPT: &str = "\u{23f3}>";

/// How long the composer waits before it stops treating fast typing as a paste.
const PASTE_SETTLE: Duration = Duration::from_millis(150);

const ESC: &str = "\x1b";
const CTRL_C: &str = "\x03";
const CTRL_O: &str = "\x0f";
const CTRL_D: &str = "\x04";

/// The pty's size, which the screen model must match.
const ROWS: u16 = 40;
const COLS: u16 = 120;

/// The engine's warning when a turn stops.
const INTERRUPTED: &str = "Interrupted";

/// What the model reads for a call the user stopped.
const STOPPED: &str = "The user stopped the turn before this ran.";

/// Nothing listens here: tests that use it never reach a model.
const NO_SERVER: &str = "http://127.0.0.1:9/v1";

/// A `koda` process on a pty. Dropping it kills the process.
struct Tui {
    child: Child,
    input: File,
    output: Arc<Mutex<Vec<u8>>>,
}

impl Tui {
    /// Start `koda` in `home` and wait for the idle composer.
    fn start(home: &Path) -> Self {
        Self::start_with_model(home, NO_SERVER)
    }

    /// Start `koda` in `home` against the model at `base_url`.
    fn start_with_model(home: &Path, base_url: &str) -> Self {
        Self::start_with_args(home, base_url, &[], IDLE_HINT)
    }

    /// [`Self::start_with_model`] with `extra` arguments, waiting until the
    /// output shows `ready`.
    fn start_with_args(home: &Path, base_url: &str, extra: &[&str], ready: &str) -> Self {
        let mut args = vec!["--provider", "lmstudio"];
        args.extend(extra);
        Self::start_with_flags(home, base_url, &args, ready)
    }

    /// [`Self::start_with_args`] with no `--provider` unless `flags` has one.
    fn start_with_flags(home: &Path, base_url: &str, flags: &[&str], ready: &str) -> Self {
        Self::start_full(home, base_url, flags, Some("stub-model"), ready)
    }

    /// Start `koda` with only `--base-url` naming the model choice, so the
    /// saved choice fills in the rest.
    fn start_without_model(home: &Path, base_url: &str) -> Self {
        Self::start_full(home, base_url, &[], None, IDLE_HINT)
    }

    /// Start `koda` with nothing choosing the provider: the default one's
    /// endpoint comes from `-c`, which sets an address without choosing.
    fn start_unchosen(home: &Path, base_url: &str, ready: &str) -> Self {
        let endpoint = format!("model_providers.lm-studio.base_url={base_url}");
        Self::start_command(home, &["-c", &endpoint], Some("stub-model"), ready)
    }

    fn start_full(
        home: &Path,
        base_url: &str,
        flags: &[&str],
        model: Option<&str>,
        ready: &str,
    ) -> Self {
        let mut args = vec!["--base-url", base_url];
        args.extend(flags);
        Self::start_command(home, &args, model, ready)
    }

    fn start_command(home: &Path, flags: &[&str], model: Option<&str>, ready: &str) -> Self {
        Self::launch(home, flags, model, ready, true)
    }

    /// `koda` on the shared server: none of the config flags the other
    /// tests pin (`--max-context-tokens`, `--mode`), which keep a run in
    /// its own process. The server it starts is stopped by [`StopServer`].
    fn start_shared(home: &Path, base_url: &str, extra: &[&str], ready: &str) -> Self {
        let mut flags = vec!["--provider", "lmstudio", "--base-url", base_url];
        flags.extend(extra);
        Self::launch(home, &flags, Some("stub-model"), ready, false)
    }

    fn launch(home: &Path, flags: &[&str], model: Option<&str>, ready: &str, pinned: bool) -> Self {
        let (child, input) = spawn_on_pty(home, flags, model, pinned);
        let output = Arc::new(Mutex::new(Vec::new()));
        let mut reader = input.try_clone().unwrap();
        let sink = Arc::clone(&output);
        // Keeps the pty drained so the TUI never blocks on a write. It ends
        // when the child closes its side.
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            while let Ok(n @ 1..) = reader.read(&mut chunk) {
                sink.lock().unwrap().extend_from_slice(&chunk[..n]);
            }
        });

        let tui = Self {
            child,
            input,
            output,
        };
        tui.wait_for_output(ready);
        tui
    }

    /// Everything the TUI has written, escape codes stripped.
    fn output_text(&self) -> String {
        let bytes = self.output.lock().unwrap().clone();
        // The resume hint is printed after the TUI leaves its screen.
        plain_text(&String::from_utf8_lossy(&bytes))
    }

    fn wait_for_output(&self, text: &str) {
        self.wait_for_output_after(0, text);
    }

    /// How much output there is so far, for [`Self::wait_for_output_after`].
    fn output_len(&self) -> usize {
        self.output.lock().unwrap().len()
    }

    /// Wait for `text` to appear past the first `start` bytes of output.
    fn wait_for_output_after(&self, start: usize, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            if self.wrote_since(start, text) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("koda never showed {text:?}");
    }

    /// Whether the output past its first `start` bytes has `text`: as
    /// written, or once the escape codes and blanks are left out of both. A
    /// redraw writes only the cells that changed and moves the cursor over
    /// the rest, so a blank between two words may never be written. Text
    /// that is itself an escape code (a notification) is matched as written.
    fn wrote_since(&self, start: usize, text: &str) -> bool {
        let output = self.output.lock().unwrap();
        let written = String::from_utf8_lossy(&output[start..]).into_owned();
        drop(output);
        let squeeze = |text: &str| -> String { text.split_whitespace().collect() };
        written.contains(text)
            || !text.contains('\x1b') && squeeze(&plain_text(&written)).contains(&squeeze(text))
    }

    /// What the terminal shows now. ratatui redraws only the cells that
    /// changed, so whether something is on screen, or gone from it, can only
    /// be read from a terminal model fed the whole output.
    fn screen(&self) -> String {
        let size = |n| std::num::NonZero::new(n).unwrap();
        let mut parser = vt100::Parser::new(size(ROWS), size(COLS), 0);
        parser.process(&self.output.lock().unwrap());
        parser.screen().contents()
    }

    /// Wait until the screen shows `text`.
    fn wait_for_screen(&self, text: &str) {
        self.wait_for_screen_that(|screen| screen.contains(text), &format!("show {text:?}"));
    }

    /// Wait until the screen no longer shows `text`.
    fn wait_for_screen_without(&self, text: &str) {
        self.wait_for_screen_that(|screen| !screen.contains(text), &format!("drop {text:?}"));
    }

    fn wait_for_screen_that(&self, ready: impl Fn(&str) -> bool, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let screen = self.screen();
            if ready(&screen) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the screen didn't {what}:\n{screen}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Send `text` in one write, as a terminal delivers a paste.
    fn paste(&mut self, text: &str) {
        self.input.write_all(text.as_bytes()).unwrap();
        std::thread::sleep(PASTE_SETTLE);
    }

    /// Answer every approval the TUI asks for with `y` until `done` holds.
    fn approve_until(&mut self, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(Instant::now() < deadline, "timed out:\n{}", self.screen());
            if self.screen().contains("[n] reject") {
                let asked = self.output_len();
                self.type_text("y");
                // Until Koda takes the key the dialog stays up, and a second
                // `y` would land in the input box: wait for the dialog to
                // close, or for the next one to be drawn.
                while !done()
                    && self.screen().contains("[n] reject")
                    && !self.wrote_since(asked, "reject")
                {
                    assert!(Instant::now() < deadline, "timed out:\n{}", self.screen());
                    std::thread::sleep(Duration::from_millis(50));
                }
            } else {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    /// Type `text`, then give the composer time to take it as typing.
    fn type_text(&mut self, text: &str) {
        self.input.write_all(text.as_bytes()).unwrap();
        std::thread::sleep(PASTE_SETTLE);
    }

    /// Type `text` and press Enter.
    fn submit(&mut self, text: &str) {
        self.type_text(text);
        self.type_text("\r");
    }

    /// Submit `prompt` and wait for its turn to end, which shows `reply`.
    ///
    /// Waiting only for the busy prompt to go isn't enough: on a slow machine
    /// the model can have the call before the screen shows the busy prompt,
    /// and keys typed then go to the running turn. A frame that shows the
    /// reply one more time was drawn during the turn or after it, so the
    /// prompt it shows says whether the turn has ended.
    fn submit_and_finish(&mut self, prompt: &str, reply: &str) {
        let before = self.screen().matches(reply).count();
        self.submit(prompt);
        self.wait_for_screen_that(
            |screen| screen.matches(reply).count() > before && !screen.contains(BUSY_PROMPT),
            &format!("finish the turn for {prompt:?}"),
        );
    }

    /// Press `key` and wait for the turn to stop: the engine says so, and
    /// the turn ends a moment later, when its `turn/completed` reaches the
    /// TUI. Keys typed before that still go to the turn.
    fn stop_turn(&mut self, key: &str) {
        let start = self.output_len();
        self.type_text(key);
        self.wait_for_output_after(start, INTERRUPTED);
        self.wait_for_screen_without(BUSY_PROMPT);
    }

    /// Whether `koda` exits. It has 30 s: a quit that meets a turn's end
    /// waits out the turn's grace (5 s), and a busy machine is slow to tear
    /// a process down.
    fn exits(&mut self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if self.child.try_wait().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        // Why it runs on isn't known by then: what it shows may say.
        eprintln!("koda didn't exit; its screen:\n{}", self.screen());
        false
    }
}

impl Drop for Tui {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `text` with its escape codes left out.
fn plain_text(text: &str) -> String {
    let mut plain = String::new();
    let mut in_escape = false;
    for c in text.chars() {
        match (in_escape, c) {
            (false, '\x1b') => in_escape = true,
            (true, c) if c.is_ascii_alphabetic() || c == '~' => in_escape = false,
            (true, _) => {}
            (false, c) => plain.push(c),
        }
    }
    plain
}

/// `koda` (with `flags`, `model`, and the pinned context window when
/// `pinned`) started in `home` on a new pty it takes as its controlling
/// terminal, and that pty's controlling end, which only this process holds
/// (koda gets the terminal's other end as its stdin, stdout and stderr only).
fn spawn_on_pty(home: &Path, flags: &[&str], model: Option<&str>, pinned: bool) -> (Child, File) {
    spawn_on_pty_from(
        Command::new(env!("CARGO_BIN_EXE_koda")),
        home,
        flags,
        model,
        pinned,
    )
}

/// [`spawn_on_pty`] for `command`: koda itself, or a shell that runs it (in
/// a terminal, the shell leads the session and koda is one of its programs).
fn spawn_on_pty_from(
    mut command: Command,
    home: &Path,
    flags: &[&str],
    model: Option<&str>,
    pinned: bool,
) -> (Child, File) {
    let (master, slave) = open_pty();
    command.args(model.map(|m| ["--model", m]).into_iter().flatten());
    if pinned {
        command.args(["--max-context-tokens", "64000"]);
    }
    command
        .args(flags)
        .arg("--project-root")
        .arg(home)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("TERM", "xterm-256color")
        // No real provider is ever called: a key from the developer's
        // shell would send the startup's Models API lookup to Anthropic.
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("GEMINI_API_KEY")
        // `/copy` and mouse copies reach the system clipboard only
        // outside SSH, and a tmux buffer only inside tmux: these keep
        // them to OSC 52 on the test's own terminal.
        .env("SSH_CONNECTION", "test")
        .env_remove("TMUX")
        .stdin(stdio(slave))
        .stdout(stdio(slave))
        .stderr(stdio(slave));
    // SAFETY: both calls are async-signal-safe and touch no parent state.
    unsafe {
        command.pre_exec(|| {
            // Make the pty this process's controlling terminal.
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn().expect("failed to start koda");
    // SAFETY: `slave` is open, and the child holds its own copies.
    unsafe { libc::close(slave) };

    // SAFETY: `master` is open and nothing else owns it.
    let input = unsafe { File::from_raw_fd(master) };
    (child, input)
}

fn open_pty() -> (RawFd, RawFd) {
    let (mut master, mut slave) = (0, 0);
    let mut size = libc::winsize {
        ws_row: ROWS,
        ws_col: COLS,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: every pointer is valid for the call, and the name and terminal
    // settings are optional.
    let opened = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            // `*mut` on macOS and `*const` on Linux.
            &raw mut size,
        )
    };
    assert_eq!(opened, 0, "openpty: {}", std::io::Error::last_os_error());
    // Neither end may reach koda but as its stdin, stdout and stderr:
    // holding its own terminal's controlling end, koda would keep that
    // terminal open after this process dies, unread, and run on.
    for fd in [master, slave] {
        // SAFETY: `fd` was just opened.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    (master, slave)
}

fn stdio(fd: RawFd) -> Stdio {
    // SAFETY: `fd` is open, and the copy is this `Stdio`'s own; it is closed
    // on exec, so koda gets it only as the stream it becomes.
    unsafe { Stdio::from_raw_fd(libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0)) }
}

/// A home directory that has been through first-run onboarding.
fn home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".config/koda")).unwrap();
    home
}

/// A home whose agent file caps a turn at one model call.
fn home_with_a_loop_cap_of_one() -> tempfile::TempDir {
    let home = home();
    std::fs::create_dir_all(home.path().join(".koda/agents")).unwrap();
    let agent = json!({"name": "default", "system_prompt": "Test.", "max_iterations": 1});
    std::fs::write(
        home.path().join(".koda/agents/default.json"),
        agent.to_string(),
    )
    .unwrap();
    home
}

#[test]
fn exit_quits_from_the_slash_popup() {
    let home = home();
    let mut tui = Tui::start(home.path());

    // Typing a slash opens the popup, so this is how `/exit` is normally run.
    tui.type_text("/exit");
    tui.type_text("\r");

    assert!(tui.exits(), "koda stayed up after /exit");
}

/// A reply that makes these tool calls, each a `(name, arguments)` pair.
fn tool_calls(calls: &[(&str, Value)]) -> ResponseTemplate {
    sse(&[
        tool_call_delta(calls),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ])
}

fn tool_call_delta(calls: &[(&str, Value)]) -> Value {
    let calls: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(index, (name, args))| {
            json!({
                "index": index,
                "id": format!("call_{index}"),
                "type": "function",
                "function": {"name": name, "arguments": args.to_string()},
            })
        })
        .collect();
    json!({"choices": [{"delta": {"tool_calls": calls}}]})
}

/// A `Bash` call writing `name` that asks first: it asks to leave the
/// sandbox, the call that asks in Auto.
fn write_file(name: &str) -> (&'static str, Value) {
    (
        "Bash",
        json!({"command": format!("printf 'x\\n' > {name}"), "outside_sandbox": true, "reason": "test"}),
    )
}

fn final_text() -> ResponseTemplate {
    sse(&[
        json!({"choices": [{"delta": {"content": "All done."}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ])
}

/// A model that sends `replies` in order, then a final reply to anything else.
async fn scripted_model(replies: Vec<ResponseTemplate>) -> FakeLlmServer {
    let server = FakeLlmServer::spawn().await;
    let next = AtomicUsize::new(0);
    server
        .mount_fn("POST", r".*/chat/completions$", move |_| {
            replies
                .get(next.fetch_add(1, Ordering::SeqCst))
                .cloned()
                .unwrap_or_else(final_text)
        })
        .await;
    server
}

async fn model_calls(server: &FakeLlmServer) -> Vec<Request> {
    server
        .received_requests()
        .await
        .into_iter()
        .filter(|request| request.url.path().ends_with("/chat/completions"))
        .collect()
}

/// Wait for model call number `count`, and return what the model was sent.
async fn wait_for_model_call(server: &FakeLlmServer, count: usize) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let calls = model_calls(server).await;
        if let Some(call) = calls.get(count - 1) {
            return String::from_utf8_lossy(&call.body).into_owned();
        }
        assert!(Instant::now() < deadline, "no model call {count}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// After a stop, no model call follows, and the next prompt runs normally.
async fn assert_stopped(tui: &mut Tui, server: &FakeLlmServer, calls_so_far: usize) -> String {
    assert_eq!(
        model_calls(server).await.len(),
        calls_so_far,
        "the turn called the model after the stop"
    );
    tui.submit("second prompt");
    let sent = wait_for_model_call(server, calls_so_far + 1).await;
    assert!(sent.contains("second prompt"), "{sent}");
    sent
}

async fn stops_at_an_approval(key: &str) {
    let server = scripted_model(vec![tool_calls(&[write_file("a.txt")])]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.submit("first prompt");
    tui.wait_for_output("reject");
    tui.stop_turn(key);

    assert!(!home.path().join("a.txt").exists(), "the tool ran");
    let sent = assert_stopped(&mut tui, &server, 1).await;
    assert!(sent.contains("a.txt"), "the model lost its call: {sent}");
    assert!(sent.contains(STOPPED), "no word of the stop: {sent}");
}

#[tokio::test(flavor = "multi_thread")]
async fn esc_stops_the_turn_at_an_approval() {
    stops_at_an_approval(ESC).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_stops_the_turn_at_an_approval() {
    stops_at_an_approval(CTRL_C).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_file_keeps_its_loop_cap_across_a_model_switch() {
    let server = scripted_model(vec![tool_calls(&[("List", json!({}))])]).await;
    let home = home_with_a_loop_cap_of_one();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.submit("/model other-model");
    tui.submit("first prompt");

    // One word at a time: a redraw skips the blank cells between words. At the
    // default cap the turn ends on the stub's final reply, with no dialog.
    tui.wait_for_output("iterations)");
    tui.wait_for_output("(1");
    let sent = wait_for_model_call(&server, 1).await;
    assert!(
        sent.contains("other-model"),
        "the switch didn't land: {sent}"
    );
}

fn bash(command: &str) -> ResponseTemplate {
    tool_calls(&[("Bash", json!({ "command": command }))])
}

/// A `Bash` call asking to leave the sandbox, offering `prefix_rule` for the
/// thread's answer.
fn outside_bash(command: &str, prefix_rule: &[&str]) -> ResponseTemplate {
    tool_calls(&[(
        "Bash",
        json!({
            "command": command, "outside_sandbox": true, "reason": "test",
            "prefix_rule": prefix_rule,
        }),
    )])
}

/// `s` allows a command's prefix for the rest of the thread, as Codex's
/// prefix rule does: a later command starting with it leaves the sandbox
/// without a prompt, while another command still asks. A destructive
/// command doesn't offer `s`, and pressing it there does nothing.
#[tokio::test(flavor = "multi_thread")]
async fn s_allows_a_prefix_for_the_thread_but_not_a_destructive_command() {
    let server = scripted_model(vec![
        outside_bash("make a.txt", &["make"]),
        outside_bash("make b.txt", &["make"]),
        outside_bash("mkdir build", &["mkdir"]),
        bash("rm -rf build"),
    ])
    .await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    std::fs::write(home.path().join("Makefile"), "%.txt:\n\ttouch $@\n").unwrap();
    tui.submit("first prompt");
    // `s` says what it covers: the prefix.
    tui.wait_for_screen("[s] `make …` this thread");
    tui.type_text("s");

    // `make b.txt` runs unasked, so the next prompt is another prefix's.
    tui.wait_for_screen("Changes `build`");
    tui.wait_for_screen("[n] reject");
    assert!(home.path().join("b.txt").exists(), "{}", tui.screen());
    assert_eq!(model_calls(&server).await.len(), 3);
    tui.type_text("y");

    tui.wait_for_screen("Deletes `build`");
    tui.wait_for_screen("[n] reject");
    assert!(!tui.screen().contains("[s]"), "{}", tui.screen());
    tui.type_text("s");
    assert!(tui.screen().contains("[n] reject"), "{}", tui.screen());
    assert_eq!(model_calls(&server).await.len(), 4);

    tui.type_text("y");
    tui.wait_for_screen("All done.");
    assert!(home.path().join("a.txt").exists());
    assert!(!home.path().join("build").exists());
}

/// A command the second model holds back is a line in the conversation, and the
/// turn goes on; Ctrl+X allows it, and Koda runs it again.
#[tokio::test(flavor = "multi_thread")]
async fn ctrl_x_allows_a_held_back_command_once() {
    let server = FakeLlmServer::claude_that_holds_back().await;
    let home = home();
    let mut tui = Tui::start_full(
        home.path(),
        &server.url(),
        &["--provider", "anthropic"],
        Some("claude-opus-5-6"),
        IDLE_HINT,
    );
    tui.submit("have a look");
    tui.wait_for_screen("Held back by the second model: you asked for a look only");
    tui.wait_for_screen("Held back: Make the file?");
    tui.wait_for_screen("Ctrl+X allows it, this once");
    tui.wait_for_screen("Done.");
    assert!(!home.path().join("made.txt").exists());
    // As long as it takes to read.
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    tui.type_text("\u{18}");
    tui.wait_for_screen("Allowed, this once: Make the file?");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !home.path().join("made.txt").exists() {
        assert!(std::time::Instant::now() < deadline, "{}", tui.screen());
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Stopping at the second call of a batch keeps what the first one did.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_keeps_the_calls_that_already_ran() {
    let batch = tool_calls(&[write_file("a.txt"), write_file("b.txt")]);
    let server = scripted_model(vec![batch]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.submit("first prompt");
    tui.wait_for_output("a.txt");
    tui.wait_for_output("reject");
    let start = tui.output_len();
    tui.type_text("y");
    tui.wait_for_output_after(start, "b.txt");
    tui.stop_turn(ESC);

    assert!(home.path().join("a.txt").exists());
    assert!(!home.path().join("b.txt").exists());
    let sent = assert_stopped(&mut tui, &server, 1).await;
    assert!(
        sent.contains("call_0"),
        "the model lost the first call: {sent}"
    );
    assert!(sent.contains(STOPPED), "no word of the stop: {sent}");
}

/// Text typed before the stop comes back to the composer instead of being lost.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_hands_steering_text_back() {
    let server = scripted_model(vec![tool_calls(&[write_file("a.txt")])]).await;
    // The model's reply waits at the gate until the steering text is in:
    // once the reply's approval is up, typed keys answer it instead.
    let gate = server.gate("first prompt").await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &gate.url());

    tui.submit("first prompt");
    wait_for_model_call(&server, 1).await;
    tui.submit("steering text");
    tui.wait_for_screen("Next: steering text");
    gate.release();
    tui.wait_for_output("reject");
    tui.stop_turn(CTRL_C);

    assert_eq!(model_calls(&server).await.len(), 1);
    tui.wait_for_screen("Not sent to the model");
    // The note is higher on the screen than the input box, and a frame can
    // arrive in pieces: wait for the box itself.
    tui.wait_for_screen_that(
        |screen| input_box(screen).contains("steeringtext"),
        "show the steering text back in the input box",
    );
    tui.type_text("\r");
    let sent = wait_for_model_call(&server, 2).await;
    assert!(sent.contains("steering text"), "{sent}");
}

/// Whether a process whose command line matches `pattern` is running.
fn running(pattern: &str) -> bool {
    Command::new("pgrep")
        .args(["-f", pattern])
        .output()
        .is_ok_and(|o| !o.stdout.is_empty())
}

/// A pasted `?` reaches the model. Mid-paste it used to open the shortcuts
/// overlay, which then swallowed the next key.
#[tokio::test(flavor = "multi_thread")]
async fn a_pasted_question_mark_reaches_the_model() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.paste("is it ok? yes, and why? because");
    tui.type_text("\r");

    let sent = wait_for_model_call(&server, 1).await;
    assert!(sent.contains("is it ok? yes, and why? because"), "{sent}");
}

/// A request to run outside the sandbox says so, with the model's question
/// and reason; `c` prints the command and `n` refuses it.
#[tokio::test(flavor = "multi_thread")]
async fn an_outside_sandbox_request_shows_its_warning_and_reason() {
    let server = scripted_model(vec![tool_calls(&[(
        "Bash",
        json!({"command": "echo hi; frobnicate", "outside_sandbox": true,
               "question": "Say hi?", "reason": "Testing the prompt"}),
    )])])
    .await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.submit("go");
    tui.wait_for_screen("[c] command");
    let screen = tui.screen();
    assert!(screen.contains("Say hi?"), "{screen}");
    assert!(
        screen.contains("`frobnicate` outside the sandbox"),
        "{screen}"
    );
    assert!(screen.contains("why: Testing the prompt"), "{screen}");
    tui.type_text("c");
    tui.wait_for_screen("    echo hi");
    tui.type_text("n");

    let sent = wait_for_model_call(&server, 2).await;
    assert!(sent.contains("User rejected this action."), "{sent}");
}

/// Quit with Ctrl+D and return the thread id Koda prints for `--resume`.
///
/// During a turn Ctrl+D stops the turn before it quits
/// (`ctrl_d_quits_during_a_turn`), which these tests don't want. So it
/// waits for the turn to end, not just its last words.
fn quit_and_read_thread_id(tui: &mut Tui) -> String {
    tui.wait_for_screen_without(BUSY_PROMPT);
    tui.type_text(CTRL_D);
    assert!(tui.exits(), "koda stayed up after Ctrl+D");
    resume_hint_thread_id(tui)
}

/// The thread id in the resume hint Koda printed as it quit.
fn resume_hint_thread_id(tui: &Tui) -> String {
    let text = tui.output_text();
    text.split("koda --resume ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .map(str::to_string)
        .unwrap_or_else(|| panic!("no resume hint in:\n{text}"))
}

/// What you typed comes back with Up after a restart. The TUI keeps it in
/// its own `history.jsonl`, in Codex's record shape, not in the database.
#[tokio::test(flavor = "multi_thread")]
async fn typed_prompts_come_back_with_up_after_a_restart() {
    let server = scripted_model(vec![final_text()]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    tui.submit("remember this prompt");
    wait_for_model_call(&server, 1).await;
    let thread = quit_and_read_thread_id(&mut tui);

    let text = std::fs::read_to_string(home.path().join(".config/koda/history.jsonl")).unwrap();
    let entry: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(entry["text"], "remember this prompt");
    assert_eq!(entry["session_id"], thread.as_str());

    let mut tui = Tui::start_with_model(home.path(), &server.url());
    tui.type_text("\x1b[A");
    tui.wait_for_screen("remember this prompt");
}

/// A resumed thread shows the earlier conversation, folded as it was live,
/// and the model gets that history with the next prompt.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_thread_shows_and_keeps_its_history() {
    let server = scripted_model(vec![tool_calls(&[(
        "Read",
        json!({"file_path": "notes.md"}),
    )])])
    .await;
    let home = home();
    std::fs::write(
        home.path().join("notes.md"),
        "alpha line\nbeta line\ngamma line\n",
    )
    .unwrap();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    tui.submit("read the notes");
    tui.wait_for_screen("All done.");
    let thread = quit_and_read_thread_id(&mut tui);

    let mut tui = Tui::start_with_args(
        home.path(),
        &server.url(),
        &["--resume", &thread],
        IDLE_HINT,
    );
    tui.wait_for_screen("thread resumed");
    let screen = tui.screen();
    assert!(screen.contains("read the notes"), "{screen}");
    assert!(
        screen.contains("Read 1 file"),
        "the read isn't folded:\n{screen}"
    );
    assert!(!screen.contains("beta line"), "{screen}");
    tui.type_text(CTRL_O);
    tui.wait_for_screen("beta line");
    tui.type_text(CTRL_O);
    tui.wait_for_screen_without("beta line");

    tui.submit("and now?");
    let sent = wait_for_model_call(&server, 3).await;
    assert!(
        sent.contains("read the notes"),
        "the model lost the history: {sent}"
    );
    assert!(
        sent.contains("beta line"),
        "the model lost the read: {sent}"
    );
    assert!(sent.contains("and now?"), "{sent}");
}

/// Shift+Tab switches Auto to Plan through the host, which records it with
/// the thread.
#[tokio::test(flavor = "multi_thread")]
async fn shift_tab_switches_the_mode_through_the_host() {
    use koda_state::thread_store::ThreadStore;
    let server = scripted_model(vec![final_text()]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    tui.wait_for_screen("AUTO");
    tui.type_text("\x1b[Z");
    tui.wait_for_screen("PLAN");
    tui.submit("hello");
    tui.wait_for_screen("All done.");
    let thread = quit_and_read_thread_id(&mut tui);
    let db = koda_state::db::Database::init(&home.path().join(".config/koda"))
        .await
        .unwrap();
    let stored = db.get_thread_mode(&thread).await.unwrap();
    assert_eq!(stored.as_deref(), Some("plan"));
}

/// A thread resumed by an id prefix opens in the mode it last ran in, as
/// the host reports it, and `/copy` copies its earlier reply: the TUI keeps
/// the replies it was sent, as Codex's `/copy` does, and reads no database.
/// On a pty: `/copy` writes the clipboard, which only the process's own
/// `SSH_CONNECTION` keeps to the test terminal's OSC 52.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_thread_keeps_its_mode_and_copy_takes_its_reply() {
    use koda_state::thread_store::ThreadStore;
    let server = scripted_model(vec![final_text()]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    tui.submit("say something");
    tui.wait_for_screen("All done.");
    let thread = quit_and_read_thread_id(&mut tui);

    // Stored in Plan, as `/plan` leaves it: it opens in Plan again.
    let db = koda_state::db::Database::init(&home.path().join(".config/koda"))
        .await
        .unwrap();
    db.set_thread_mode(&thread, "plan").await.unwrap();
    drop(db);

    let mut tui = Tui::start_with_args(
        home.path(),
        &server.url(),
        &["--resume", &thread[..8]],
        IDLE_HINT,
    );
    tui.wait_for_screen("thread resumed");
    tui.wait_for_screen("PLAN");
    run_command(&mut tui, "/copy");
    tui.wait_for_screen("Copied last response");
    let screen = tui.screen();
    assert!(screen.contains("All done"), "{screen}");
}

/// Ctrl+D on an empty composer quits during a turn too, as in Codex. It
/// used to go to the composer and do nothing. The turn stops first, so its
/// command ends and the thread can be resumed.
#[tokio::test(flavor = "multi_thread")]
async fn ctrl_d_quits_during_a_turn() {
    // 33 s: no other test sleeps that long, so pgrep finds only this one.
    let server = scripted_model(vec![tool_calls(&[(
        "Bash",
        json!({"command": "sleep 33"}),
    )])])
    .await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.submit("run it");
    tui.approve_until(|| running("sleep 33"));
    tui.type_text(CTRL_D);
    assert!(tui.exits(), "koda stayed up after Ctrl+D during a turn");
    let thread = resume_hint_thread_id(&tui);
    // A killed process is gone once it next runs, which a busy machine delays.
    let deadline = Instant::now() + Duration::from_secs(30);
    while running("sleep 33") {
        assert!(Instant::now() < deadline, "the command outlived the quit");
        std::thread::sleep(Duration::from_millis(50));
    }

    let tui = Tui::start_with_args(
        home.path(),
        &server.url(),
        &["--resume", &thread],
        IDLE_HINT,
    );
    tui.wait_for_screen("thread resumed");
    assert!(tui.screen().contains("run it"), "{}", tui.screen());
}

/// The first run greets the user and opens the provider picker, and a prompt
/// still gets its answer once the picker is closed. The next start isn't a
/// first run.
#[tokio::test(flavor = "multi_thread")]
async fn the_first_run_greets_and_still_answers() {
    let server = scripted_model(vec![]).await;
    // No `.config/koda`: Koda has never run here.
    let home = tempfile::tempdir().unwrap();
    // Nothing chooses the provider: the first run asks which one.
    let mut tui = Tui::start_unchosen(home.path(), &server.url(), "Welcome to Koda");
    tui.wait_for_screen("koda --oss");
    tui.wait_for_screen("Choose your LLM provider");
    tui.type_text(ESC);
    tui.wait_for_screen_without("Choose your LLM provider");

    tui.submit("hello");
    let sent = wait_for_model_call(&server, 1).await;
    assert!(sent.contains("hello"), "{sent}");
    tui.wait_for_screen("All done.");
    let _ = quit_and_read_thread_id(&mut tui);

    let tui = Tui::start_with_model(home.path(), &server.url());
    assert!(
        !tui.screen().contains("Welcome to Koda"),
        "{}",
        tui.screen()
    );
}

/// A first run that chose its provider on the command line goes straight to
/// the composer, as Codex shows only the screens its resolved setup still
/// needs: the picker would only ask again what `--provider` said, or what
/// `--base-url` said, since the host takes the provider from the address.
#[tokio::test(flavor = "multi_thread")]
async fn a_first_run_that_chose_its_provider_skips_the_picker() {
    let server = scripted_model(vec![]).await;
    // No `.config/koda`: Koda has never run here.
    let home = tempfile::tempdir().unwrap();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    let screen = tui.screen();
    assert!(!screen.contains("Welcome to Koda"), "{screen}");
    assert!(!screen.contains("Choose your LLM provider"), "{screen}");

    tui.submit("hello");
    let sent = wait_for_model_call(&server, 1).await;
    assert!(sent.contains("hello"), "{sent}");
    tui.wait_for_screen("All done.");

    // `--base-url` alone chooses too.
    let home = tempfile::tempdir().unwrap();
    let tui = Tui::start_with_flags(home.path(), &server.url(), &[], IDLE_HINT);
    let screen = tui.screen();
    assert!(!screen.contains("Welcome to Koda"), "{screen}");
    assert!(!screen.contains("Choose your LLM provider"), "{screen}");
}

/// A model picked in `/model` is the next start's choice: the host saves it
/// (`config/batchWrite`) and a new thread starts from it, with the flags
/// winning where they name something.
#[tokio::test(flavor = "multi_thread")]
async fn a_model_choice_is_the_next_starts_choice() {
    let server = scripted_model(vec![]).await;
    let models = json!({"object": "list", "data": [
        {"id": "stub-local", "object": "model", "type": "llm", "state": "loaded"}
    ]});
    server.mount_ok("GET", r".*/models$", models).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    run_command(&mut tui, "/model");
    tui.wait_for_screen("Select a model");
    tui.wait_for_screen("enter default \u{00b7} s thread");
    highlight(&mut tui, "stub-local");
    tui.type_text("\r");
    tui.wait_for_screen("Model: stub-local \u{00b7} default");
    quit_and_read_thread_id(&mut tui);

    // Only `--base-url`, LM Studio's like the saved one: the saved model.
    let mut tui = Tui::start_without_model(home.path(), &server.url());
    tui.submit("which model");
    let sent = wait_for_model_call(&server, 1).await;
    assert!(sent.contains(r#""model":"stub-local""#), "{sent}");
}

/// An address `-c` gives a provider is this run's: `/provider` goes there,
/// and the one saved in `config.toml` stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_provider_choice_leaves_a_one_run_address_out_of_the_file() {
    let server = scripted_model(vec![]).await;
    let models = json!({"object": "list", "data": [{"id": "stub-local", "object": "model"}]});
    server.mount_ok("GET", r".*/models$", models).await;
    let home = home();
    let config = home.path().join(".config/koda/config.toml");
    let saved = format!("[model_providers.llama-cpp]\nbase_url = \"{NO_SERVER}\"\n");
    std::fs::write(&config, &saved).unwrap();
    let this_run = format!("model_providers.llama-cpp.base_url={}", server.url());
    let flags = ["--provider", "lmstudio", "-c", &this_run];
    let mut tui = Tui::start_with_flags(home.path(), &server.url(), &flags, IDLE_HINT);

    run_command(&mut tui, "/provider llama-cpp");
    tui.wait_for_screen("llama-cpp URL");
    tui.wait_for_screen(&server.url());
    tui.type_text("\r");
    tui.wait_for_screen("New thread on llama.cpp (stub-local)");
    quit_and_read_thread_id(&mut tui);

    let file = std::fs::read_to_string(&config).unwrap();
    assert!(file.contains("model_provider = \"llama-cpp\""), "{file}");
    assert!(file.contains(NO_SERVER), "the saved one is gone: {file}");
    assert!(!file.contains(&server.url()), "a flag was saved: {file}");
}

/// The address an agent's file names is for runs as that agent: `/model` in one
/// leaves the address saved for the provider.
#[tokio::test(flavor = "multi_thread")]
async fn a_model_choice_leaves_an_agents_address_out_of_the_file() {
    let server = scripted_model(vec![]).await;
    let models = json!({"object": "list", "data": [{"id": "stub-local", "object": "model"}]});
    server.mount_ok("GET", r".*/models$", models).await;
    let home = home();
    let folder = home.path().join(".config/koda");
    let config = folder.join("config.toml");
    std::fs::create_dir_all(folder.join("agents")).unwrap();
    let agent = json!({
        "name": "named", "system_prompt": "Help.",
        "provider": "lm-studio", "base_url": server.url(), "model": "own-model",
    });
    std::fs::write(folder.join("agents/named.json"), agent.to_string()).unwrap();
    let saved = format!("[model_providers.lm-studio]\nbase_url = \"{NO_SERVER}\"\n");
    std::fs::write(&config, &saved).unwrap();
    let mut tui = Tui::start_command(home.path(), &["--agent", "named"], None, IDLE_HINT);

    run_command(&mut tui, "/model stub-local");
    tui.wait_for_screen("stub-local");
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let file = loop {
        let file = std::fs::read_to_string(&config).unwrap();
        if file.contains("model = \"stub-local\"") {
            break file;
        }
        assert!(std::time::Instant::now() < deadline, "not saved: {file}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(file.contains(NO_SERVER), "the saved one is gone: {file}");
    assert!(
        !file.contains(&server.url()),
        "the agent's was saved: {file}"
    );
    quit_and_read_thread_id(&mut tui);
}

/// Flags are for one run, as Codex's are: a `--base-url` and `--model` given
/// at startup are never written into config.toml; only `/model` and
/// `/provider` save a choice.
#[tokio::test(flavor = "multi_thread")]
async fn startup_flags_are_not_saved() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    tui.submit("hi");
    wait_for_model_call(&server, 1).await;
    quit_and_read_thread_id(&mut tui);
    let config = home.path().join(".config/koda/config.toml");
    let saved = std::fs::read_to_string(&config).unwrap_or_default();
    assert!(!saved.contains("stub-model"), "a flag was saved: {saved}");
    assert!(!saved.contains(&server.url()), "a flag was saved: {saved}");
}

/// A message that can't be saved isn't sent. The turn reads the conversation
/// back from the database, so an unsaved message went out as a request with
/// no messages, which the API rejected with an error that read like a key
/// problem. Deleting the thread under the running TUI makes the save fail
/// the way a mistyped `--resume` id once did.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_cant_be_saved_isnt_sent() {
    use koda_state::thread_store::ThreadStore;
    let server = scripted_model(vec![]).await;
    let home = home();
    // Koda stores the project root canonicalized (/var is /private/var on macOS).
    let tui_project = std::fs::canonicalize(home.path()).unwrap();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    let db = koda_state::db::Database::open(&home.path().join(".config/koda/db/koda.db"))
        .await
        .unwrap();
    let threads = db.list_threads(10, &tui_project).await.unwrap();
    assert_eq!(threads.len(), 1, "one running thread");
    assert!(db.delete_thread(&threads[0].id).await.unwrap());

    tui.submit("this one can't be saved");
    tui.wait_for_screen("Couldn't save your message, so it wasn't sent");
    // The text is back in the box to send again.
    tui.wait_for_screen("this one can't be saved");
    assert!(
        model_calls(&server).await.is_empty(),
        "the model was called"
    );
}

// ── Slash commands, before the client API moves them ──────────────────────
//
// Each test checks what a command changes, mostly what the model is sent
// next, not only what the screen says, so the move behind one client API
// can't break one quietly.

/// A reply with this text and nothing else.
fn text_reply(text: &str) -> ResponseTemplate {
    sse(&[
        json!({"choices": [{"delta": {"content": text}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ])
}

/// Run `command`: type it, wait until the input box shows all of it, then
/// Enter. Typed in one write, a command can reach Koda as a fast burst that
/// Koda holds as a paste until it goes quiet. An Enter that arrives while
/// the text is held puts it in the box first and then submits (the test
/// below), so the command runs either way; the wait makes a command that
/// didn't arrive whole fail here, showing the box, not at a later step.
fn run_command(tui: &mut Tui, command: &str) {
    tui.type_text(command);
    let want: String = command.split_whitespace().collect();
    tui.wait_for_screen_that(
        |screen| input_box(screen).ends_with(&want),
        &format!("show {command:?} in the input box"),
    );
    tui.type_text("\r");
}

/// The input box's text, prompt glyph included, whitespace removed so a
/// wrapped line compares equal: the lines between the last two horizontal
/// rules.
fn input_box(screen: &str) -> String {
    let lines: Vec<&str> = screen.lines().collect();
    let rules: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.matches('\u{2500}').count() >= 20)
        .map(|(i, _)| i)
        .collect();
    let [.., top, bottom] = rules[..] else {
        return String::new();
    };
    lines[top + 1..bottom]
        .iter()
        .flat_map(|line| line.split_whitespace())
        .collect()
}

const DOWN: &str = "\x1b[B";

/// In an open picker, press Down until the highlighted line shows `text`.
/// Pickers move with the arrow keys only, and Down wraps.
fn highlight(tui: &mut Tui, text: &str) {
    let on = |screen: &str| {
        screen
            .lines()
            .any(|line| line.trim_start().starts_with('\u{203a}') && line.contains(text))
    };
    for _ in 0..40 {
        let screen = tui.screen();
        if on(&screen) {
            // The list may still be loading or reordering: the row counts
            // once the highlight stays on it (a picked fork once landed on
            // the original on a busy macOS runner, 2026-11-27).
            std::thread::sleep(Duration::from_millis(300));
            if on(&tui.screen()) {
                return;
            }
            continue;
        }
        tui.type_text(DOWN);
        // Read again once the move is drawn, so one press isn't seen twice.
        let deadline = Instant::now() + Duration::from_secs(2);
        while tui.screen() == screen && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    panic!("never highlighted {text:?}:\n{}", tui.screen());
}

/// A command whose start is typed and whose rest arrives as a paste,
/// Enter included, runs whole. This is also what a busy Koda sees when it
/// reads typed keys late, in one batch. The typed `/me` opens the slash popup;
/// the open popup used to take Enter while the rest was still held as a
/// paste, complete `/memory `, and the held text then landed after it:
/// `/memory mory`.
#[tokio::test(flavor = "multi_thread")]
async fn enter_during_a_held_paste_does_not_reach_the_slash_popup() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    for ch in ["/", "m", "e"] {
        tui.type_text(ch);
    }
    tui.wait_for_screen("/memory");
    tui.type_text("mory\r");
    tui.wait_for_screen("Instructions:");
    let screen = tui.screen();
    assert!(!screen.contains("memory mory"), "{screen}");
}

/// Picking a model in `/model` changes it on the host, for the same
/// thread and server; another provider's model is refused with the way to
/// switch provider.
#[tokio::test(flavor = "multi_thread")]
async fn model_picker_pick_changes_the_model_on_the_host() {
    let server = scripted_model(vec![text_reply("From stub-local.")]).await;
    let models = json!({"object": "list", "data": [
        {"id": "stub-local", "object": "model", "type": "llm", "state": "loaded"}
    ]});
    server.mount_ok("GET", r".*/models$", models).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    run_command(&mut tui, "/model");
    tui.wait_for_screen("Select a model");
    highlight(&mut tui, "stub-local");
    tui.type_text("\r");
    tui.wait_for_screen("Model: stub-local");

    run_command(&mut tui, "/model gemini-flash");
    tui.wait_for_screen("(/provider)");

    tui.submit("which model");
    let sent = wait_for_model_call(&server, 1).await;
    assert!(sent.contains(r#""model":"stub-local""#), "{sent}");
    tui.wait_for_screen("From stub-local.");
}

/// `/resume` lists earlier threads; picking one resumes it, and the model
/// gets its history.
#[tokio::test(flavor = "multi_thread")]
async fn threads_picker_resumes_an_earlier_thread() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    tui.submit("alpha topic please");
    tui.wait_for_screen("All done.");
    quit_and_read_thread_id(&mut tui);

    let mut tui = Tui::start_with_model(home.path(), &server.url());
    run_command(&mut tui, "/resume");
    tui.wait_for_screen("Threads");
    highlight(&mut tui, "alpha topic");
    tui.type_text("\r");
    tui.wait_for_screen("Resumed thread");

    tui.submit("continue it");
    let sent = wait_for_model_call(&server, 2).await;
    assert!(sent.contains("alpha topic please"), "history lost: {sent}");
    assert!(sent.contains("continue it"), "{sent}");
}

/// `koda resume` with no thread named opens the list, as `codex resume`
/// does; `koda resume --last "…"` opens the most recent and sends the
/// prompt in it.
#[tokio::test(flavor = "multi_thread")]
async fn koda_resume_opens_the_list_or_the_last_thread() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    tui.submit("delta topic please");
    tui.wait_for_screen("All done.");
    quit_and_read_thread_id(&mut tui);

    let mut tui = Tui::start_with_args(home.path(), &server.url(), &["resume"], "Threads");
    highlight(&mut tui, "delta topic");
    tui.type_text("\r");
    tui.wait_for_screen("Resumed thread");
    quit_and_read_thread_id(&mut tui);

    let tui = Tui::start_with_args(
        home.path(),
        &server.url(),
        &["resume", "--last", "carry it on"],
        "thread resumed",
    );
    let sent = wait_for_model_call(&server, 2).await;
    assert!(sent.contains("delta topic please"), "history lost: {sent}");
    assert!(sent.contains("carry it on"), "{sent}");
    tui.wait_for_screen("All done.");
}

/// `--mode` on a resume wins over the thread's own mode, for a thread
/// named and for one picked from the list; without it the thread keeps its
/// own.
#[tokio::test(flavor = "multi_thread")]
async fn a_mode_flag_wins_over_the_resumed_threads_own() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    tui.submit("delta topic please");
    tui.wait_for_screen("All done.");
    quit_and_read_thread_id(&mut tui);

    for (args, mode) in [
        (&["resume", "--last", "--mode", "plan"][..], "PLAN"),
        (&["resume", "--last"], "PLAN"),
        (&["resume", "--last", "--mode", "auto"], "AUTO"),
        (&["fork", "--last", "--mode", "plan"], "PLAN"),
        (&["resume", "--last", "--mode", "auto"], "AUTO"),
    ] {
        let mut tui = Tui::start_with_args(home.path(), &server.url(), args, "thread resumed");
        tui.wait_for_screen(mode);
        quit_and_read_thread_id(&mut tui);
    }

    for (args, mode) in [
        (&["resume", "--mode", "plan"][..], "PLAN"),
        (&["resume"], "PLAN"),
        (&["resume", "--mode", "auto"], "AUTO"),
        (&["fork", "--mode", "plan"], "PLAN"),
    ] {
        let fork = args[0] == "fork";
        let title = if fork {
            "Fork which thread?"
        } else {
            "Threads"
        };
        let mut tui = Tui::start_with_args(home.path(), &server.url(), args, title);
        highlight(&mut tui, "delta topic");
        tui.type_text("\r");
        tui.wait_for_screen(if fork {
            "Forked into"
        } else {
            "thread resumed"
        });
        tui.wait_for_screen(mode);
        quit_and_read_thread_id(&mut tui);
    }
}

/// `koda -i FILE "prompt"` sends the image with the prompt, as `codex -i`
/// does, marked `[Image #1]` in the message.
#[tokio::test(flavor = "multi_thread")]
async fn image_flag_sends_the_image_with_the_first_prompt() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let image = home.path().join("red.png");
    std::fs::write(&image, RED_PNG).unwrap();
    let image = image.to_string_lossy().to_string();
    let tui = Tui::start_with_args(
        home.path(),
        &server.url(),
        &[
            "-c",
            r#"model_input_modalities=["text","image"]"#,
            "-i",
            &image,
            "what colour",
        ],
        "stub-model",
    );
    tui.wait_for_screen("All done.");
    let sent = wait_for_model_call(&server, 1).await;
    assert!(sent.contains("data:image/png;base64,"), "no image: {sent}");
    assert!(sent.contains("[Image #1] what colour"), "{sent}");
    drop(tui);
}

/// A stdio MCP server with one tool, `lookup`.
const MCP_SERVER: &str = r#"while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"notes","version":"0.1.0"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"lookup","description":"Look a note up","inputSchema":{"type":"object","properties":{}}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"lookup-ran"}]}}\n' "$id" ;;
  esac
done
"#;

/// `koda mcp` in `home`, as a second process beside the TUI. Returns stdout.
fn koda_mcp(home: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_koda"))
        .arg("mcp")
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .output()
        .expect("koda mcp");
    assert!(out.status.success(), "koda mcp {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// Servers are added and removed with `koda mcp` from a terminal, as with
/// `codex mcp`; `/mcp reconnect` has the open thread take the change, the
/// next turn waits for a server still starting so its tools reach the
/// model, `/mcp` lists it, and the status bar counts it.
#[tokio::test(flavor = "multi_thread")]
async fn koda_mcp_and_reconnect_change_the_tools_the_model_gets() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let script = home.path().join("notes-server.sh");
    std::fs::write(&script, MCP_SERVER).unwrap();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    run_command(&mut tui, "/mcp");
    tui.wait_for_screen("No MCP servers configured");

    let added = koda_mcp(
        home.path(),
        &["add", "notes", "--", "sh", &script.display().to_string()],
    );
    assert!(added.contains("Added MCP server 'notes'"), "{added}");
    run_command(&mut tui, "/mcp reconnect");
    tui.wait_for_screen("Reloaded MCP servers");
    tui.submit("use your tools");
    let sent = wait_for_model_call(&server, 1).await;
    assert!(
        sent.contains("notes__lookup"),
        "MCP tool not offered: {sent}"
    );
    tui.wait_for_screen("All done.");
    tui.wait_for_screen_without(BUSY_PROMPT);
    run_command(&mut tui, "/mcp");
    tui.wait_for_screen("notes (1 tools)");
    tui.wait_for_screen("\u{26a1}1/1");

    run_command(&mut tui, "/mcp add other sh x");
    tui.wait_for_screen("koda mcp add <name>");

    koda_mcp(home.path(), &["remove", "notes"]);
    run_command(&mut tui, "/mcp reconnect");
    tui.wait_for_screen("No MCP servers configured");
    tui.submit("and now");
    let sent = wait_for_model_call(&server, 2).await;
    assert!(
        !sent.contains("notes__lookup"),
        "removed tool still offered: {sent}"
    );
}

/// A server stored before the TUI starts starts with its thread, and the
/// first turn waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_stored_server_starts_with_the_tui() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let script = home.path().join("notes-server.sh");
    std::fs::write(&script, MCP_SERVER).unwrap();
    koda_mcp(
        home.path(),
        &["add", "notes", "--", "sh", &script.display().to_string()],
    );
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    tui.submit("use your tools");
    let sent = wait_for_model_call(&server, 1).await;
    assert!(
        sent.contains("notes__lookup"),
        "MCP tool not offered: {sent}"
    );
    tui.wait_for_screen("\u{26a1}1/1");
}

/// `/memory` lists the instruction files the thread reads, from the host
/// (`instructionSources`).
#[tokio::test(flavor = "multi_thread")]
async fn memory_lists_the_instruction_files() {
    let server = scripted_model(vec![]).await;
    let home = home();
    std::fs::write(home.path().join("AGENTS.md"), "Project rule.").unwrap();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    run_command(&mut tui, "/memory");
    tui.wait_for_screen("Instructions: AGENTS.md");
}

/// `/compact` summarizes the earlier turns with the model, and the next
/// request carries the summary instead of the turns it replaced.
#[tokio::test(flavor = "multi_thread")]
async fn compact_replaces_earlier_turns_with_the_summary() {
    let summary = "<summary>SUMMARY-MARKER-QUOKKA covers the earlier turns.</summary>";
    let server = scripted_model(vec![
        final_text(),
        final_text(),
        final_text(),
        text_reply(summary),
    ])
    .await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    for (n, prompt) in ["turn one oldest", "turn two", "turn three"]
        .iter()
        .enumerate()
    {
        tui.submit_and_finish(prompt, "All done.");
        wait_for_model_call(&server, n + 1).await;
    }

    run_command(&mut tui, "/compact");
    // "Compacted" can be drawn before the compaction's turn ends, and text
    // entered then is refused as a steer and comes back to the input box.
    tui.wait_for_screen_that(
        |screen| screen.contains("Compacted") && !screen.contains(BUSY_PROMPT),
        "finish the compaction",
    );
    let sent = wait_for_model_call(&server, 4).await;
    assert!(
        sent.contains("turn one oldest"),
        "the summary call lacks history: {sent}"
    );

    tui.submit("after compaction");
    let sent = wait_for_model_call(&server, 5).await;
    assert!(sent.contains("SUMMARY-MARKER-QUOKKA"), "no summary: {sent}");
    // The summary carries earlier prompts as text; the turn itself is gone.
    let body: Value = serde_json::from_str(&sent).unwrap();
    let as_message = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["content"] == "turn one oldest");
    assert!(!as_message, "the oldest turn survived as a message: {sent}");
    assert!(sent.contains("after compaction"), "{sent}");
}

/// Esc stops `/compact` as it stops a turn (the host runs it as one), and
/// the history stays as it was. Text typed meanwhile isn't for the summary: the
/// TUI says so, and has it back in the input box after.
#[tokio::test(flavor = "multi_thread")]
async fn esc_stops_a_compaction_and_keeps_the_history() {
    let server = scripted_model(vec![
        final_text(),
        final_text(),
        final_text(),
        text_reply("<summary>NEVER-SEEN</summary>").set_delay(Duration::from_secs(30)),
        final_text(),
    ])
    .await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    for (n, prompt) in ["turn one oldest", "turn two", "turn three"]
        .iter()
        .enumerate()
    {
        tui.submit_and_finish(prompt, "All done.");
        wait_for_model_call(&server, n + 1).await;
    }

    run_command(&mut tui, "/compact");
    wait_for_model_call(&server, 4).await;
    tui.submit("typed meanwhile");
    tui.wait_for_screen("Not sent: typed meanwhile");
    tui.stop_turn(ESC);

    tui.wait_for_screen_that(
        |screen| input_box(screen).contains("typedmeanwhile"),
        "show the text back in the input box",
    );
    tui.type_text("\r");
    let sent = wait_for_model_call(&server, 5).await;
    let body: Value = serde_json::from_str(&sent).unwrap();
    let kept = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["content"] == "turn one oldest");
    assert!(kept, "the oldest turn is gone: {sent}");
    assert!(!sent.contains("NEVER-SEEN"), "{sent}");
}

/// No more model calls come within a couple of seconds: nothing started a
/// turn on its own.
async fn assert_no_more_calls(server: &FakeLlmServer, calls: usize) {
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        model_calls(server).await.len(),
        calls,
        "a turn started that nobody asked for"
    );
}

/// Text sent while the model works reaches it at the next call of the same
/// turn, after the tool result it was waiting on. It isn't handed back or
/// run again as a turn of its own.
#[tokio::test(flavor = "multi_thread")]
async fn steering_text_reaches_the_next_call_of_the_turn() {
    let read = tool_calls(&[("Read", json!({"file_path": "notes.md"}))]);
    let server = scripted_model(vec![read]).await;
    // The model's reply waits at the gate until Koda has taken the steering
    // text, which the TUI then shows: text sent after the reply would miss
    // the turn's next call.
    let gate = server.gate("first prompt").await;
    let home = home();
    std::fs::write(home.path().join("notes.md"), "alpha line\n").unwrap();
    let mut tui = Tui::start_with_model(home.path(), &gate.url());

    tui.submit("first prompt");
    wait_for_model_call(&server, 1).await;
    tui.submit("steering text");
    tui.wait_for_screen("Next: steering text");
    gate.release();

    let sent = wait_for_model_call(&server, 2).await;
    let body: Value = serde_json::from_str(&sent).unwrap();
    let messages = body["messages"].as_array().unwrap();
    let result = messages
        .iter()
        .position(|m| m["role"] == "tool")
        .unwrap_or_else(|| panic!("no tool result: {sent}"));
    let steer = messages
        .iter()
        .position(|m| m["role"] == "user" && m.to_string().contains("steering text"))
        .unwrap_or_else(|| panic!("no steering text: {sent}"));
    assert!(steer > result, "steering text before the result: {sent}");

    tui.wait_for_screen("All done.");
    tui.wait_for_screen_without(BUSY_PROMPT);
    let screen = tui.screen();
    assert!(!screen.contains("Not sent to the model"), "{screen}");
    assert!(!input_box(&screen).contains("steeringtext"), "{screen}");
    assert_no_more_calls(&server, 2).await;
}

/// About 9,000 characters of text that doesn't repeat, each line starting
/// with `marker`.
fn long_text(marker: &str, seed: u64) -> String {
    let mut x = seed;
    (0..120)
        .map(|i| {
            let mut words = String::new();
            for _ in 0..3 {
                // splitmix64
                x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
                let mut z = x;
                z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
                words.push_str(&format!(" {:016x}", z ^ (z >> 31)));
            }
            format!("{marker} {i}:{words}\n")
        })
        .collect()
}

/// A turn whose context passes the compaction threshold compacts before its
/// next call and goes on: the summary call gets the oldest reply, the call
/// after it carries the summary and the user's prompt instead of it, and
/// the turn ends on its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_compaction_during_a_turn_lets_the_turn_go_on() {
    let summary = "<summary>SUMMARY-MARKER-WOMBAT covers the replies.</summary>";
    let home = home();
    // Six replies of about 9,000 characters, each with a small read: past a
    // fifth of the 64,000-token window, so there is history enough to
    // compact. The bulk is the model's own text because Koda shortens older
    // reads during a turn, and one call per reply because compaction keeps a
    // call with its results.
    let mut replies: Vec<ResponseTemplate> = (0..6u64)
        .map(|n| {
            let name = format!("part{n}.txt");
            std::fs::write(home.path().join(&name), "a line\n").unwrap();
            let marker = if n == 0 {
                "OLDEST-REPLY-MARKER"
            } else {
                "later"
            };
            let mut chunks = vec![
                json!({"choices": [{"delta": {"content": long_text(marker, n)}}]}),
                tool_call_delta(&[("Read", json!({ "file_path": name }))]),
                json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
            ];
            // The provider counts far more than Koda's estimate at the last
            // reply, so the call after it starts past the threshold.
            if n == 5 {
                chunks.push(json!({"choices": [], "usage": {
                    "prompt_tokens": 56_000, "completion_tokens": 10, "total_tokens": 56_010,
                }}));
            }
            sse(&chunks)
        })
        .collect();
    replies.push(text_reply(summary));
    let server = scripted_model(replies).await;
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.submit("first prompt");
    // The replies scroll it off the screen; it is in the output. The words
    // are the TUI's own, from the compaction item (`protocol_text`).
    tui.wait_for_output("% \u{2014} compacting...");
    let sent = wait_for_model_call(&server, 7).await;
    assert!(
        sent.contains("OLDEST-REPLY-MARKER"),
        "the summary call lacks the oldest reply: {sent}"
    );

    let sent = wait_for_model_call(&server, 8).await;
    assert!(sent.contains("SUMMARY-MARKER-WOMBAT"), "no summary: {sent}");
    assert!(sent.contains("first prompt"), "the prompt was lost: {sent}");
    assert!(
        !sent.contains("OLDEST-REPLY-MARKER"),
        "the oldest reply survived the compaction: {sent}"
    );

    tui.wait_for_screen("All done.");
    tui.wait_for_screen_without(BUSY_PROMPT);
    assert_no_more_calls(&server, 8).await;
}

/// A sub-agent that finishes hands its answer to the turn, and the turn ends
/// after its last reply; nothing starts another turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_sub_agent_starts_no_other_turn() {
    let invoke = tool_calls(&[(
        "InvokeAgent",
        json!({"agent_name": "explore", "prompt": "look around"}),
    )]);
    // A sub-agent runs the main loop, so its call streams too.
    let server = scripted_model(vec![invoke, text_reply("SUB-AGENT-ANSWER")]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.submit("first prompt");
    let sent = wait_for_model_call(&server, 3).await;
    assert!(
        sent.contains("SUB-AGENT-ANSWER"),
        "no sub-agent answer: {sent}"
    );
    tui.wait_for_screen("All done.");
    tui.wait_for_screen_without(BUSY_PROMPT);
    assert_no_more_calls(&server, 3).await;
}

/// A background process outlives Esc and Ctrl+C, during a turn and at idle,
/// with the overlay reminding that `/stop` stops it; `/stop` does (6f, as
/// in Codex). Before, Esc and Ctrl+C stopped every background process.
#[tokio::test(flavor = "multi_thread")]
async fn a_background_process_runs_until_stop() {
    // 35 s: no other test sleeps that long, so pgrep finds only this one.
    let started = tool_calls(&[("Bash", json!({"command": "sleep 35", "background": true}))]);
    let slow = final_text().set_delay(Duration::from_secs(10));
    let server = scripted_model(vec![started, final_text(), slow]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.submit("start it");
    tui.approve_until(|| running("sleep 35"));
    tui.wait_for_screen("All done.");
    tui.wait_for_screen_without(BUSY_PROMPT);
    tui.wait_for_screen("/stop to stop");
    assert!(tui.screen().contains("sleep 35"), "{}", tui.screen());
    // Its age counts up: `startedAt` is in milliseconds.
    tui.wait_for_screen_that(
        |screen| {
            screen.lines().any(|line| {
                line.contains("process:") && line.contains("s)") && !line.contains("<1s")
            })
        },
        "show the process's age",
    );

    // Esc during a turn stops the turn, not the process.
    tui.submit("another");
    wait_for_model_call(&server, 3).await;
    tui.stop_turn(ESC);
    // At idle, Esc does nothing here and Ctrl+C arms quit.
    tui.type_text(ESC);
    tui.type_text(CTRL_C);
    tui.wait_for_screen("Press Ctrl+C again");
    std::thread::sleep(Duration::from_millis(500));
    assert!(running("sleep 35"), "{}", tui.screen());
    assert!(tui.screen().contains("/stop to stop"), "{}", tui.screen());

    tui.submit("/stop");
    tui.wait_for_screen("Stopped 1 background task.");
    tui.wait_for_screen_without("/stop to stop");
    // A killed process is gone once it next runs, which a busy machine delays.
    let deadline = Instant::now() + Duration::from_secs(30);
    while running("sleep 35") {
        assert!(Instant::now() < deadline, "/stop left it running");
        std::thread::sleep(Duration::from_millis(50));
    }
    tui.submit("/stop");
    tui.wait_for_screen("Nothing is running in the background.");
}

/// A sub-agent's row shows above the status bar while it works, with Esc
/// as what stops it, and goes when it returns. The row comes from the
/// turn's events, not from the engine's registry (6f).
#[tokio::test(flavor = "multi_thread")]
async fn a_sub_agent_row_shows_while_it_works() {
    let invoke = tool_calls(&[(
        "InvokeAgent",
        json!({"agent_name": "explore", "prompt": "look around"}),
    )]);
    // A sub-agent runs the main loop, so its call streams.
    let server = scripted_model(vec![invoke, text_reply("SUB-AGENT-ANSWER")]).await;
    // The sub-agent's answer waits at the gate until its row has been seen.
    let gate = server.gate("look around").await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &gate.url());

    tui.submit("first prompt");
    tui.wait_for_screen_that(
        |screen| {
            screen
                .lines()
                .any(|line| line.contains("explore") && line.contains("(") && line.contains("s)"))
                && screen.contains("Esc to interrupt")
        },
        "show the sub-agent's row",
    );
    gate.release();
    tui.wait_for_screen("All done.");
    tui.wait_for_screen_without("Esc to interrupt");
}

/// An edit's approval shows its diff above the dialog, drawn from the
/// request's `changes` (6h-b2), and the edit runs once approved. In Auto an
/// edit asks only for Koda's own settings, so it edits a file there.
#[tokio::test(flavor = "multi_thread")]
async fn an_edits_approval_shows_its_diff() {
    let file = ".config/koda/notes.md";
    let edit = json!({"file_path": file, "old_str": "old line", "new_str": "new line"});
    let server = scripted_model(vec![
        // Koda edits only a file the model has read.
        tool_calls(&[("Read", json!({"file_path": file}))]),
        tool_calls(&[("Edit", edit)]),
    ])
    .await;
    let home = home();
    std::fs::create_dir_all(home.path().join(".config/koda")).unwrap();
    std::fs::write(home.path().join(file), "old line\n").unwrap();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.submit("edit it");
    tui.wait_for_screen("[n] reject");
    tui.wait_for_screen("1 - old line");
    tui.wait_for_screen("1 + new line");
    tui.type_text("y");
    tui.wait_for_screen("All done.");
    let content = std::fs::read_to_string(home.path().join(file)).unwrap();
    assert_eq!(content, "new line\n");
}

/// The status bar says how much context is left after a call, as Codex's
/// footer does, and the turn ends saying how long it worked (6h-b2).
#[tokio::test(flavor = "multi_thread")]
async fn the_status_bar_says_how_much_context_is_left() {
    // 38,000 of the 64,000-token window: with Codex's 12,000-token
    // baseline left out of both, half is left.
    let reply = sse(&[
        json!({"choices": [{"delta": {"content": "All done."}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {
            "prompt_tokens": 37_990, "completion_tokens": 10, "total_tokens": 38_000,
        }}),
    ]);
    let server = scripted_model(vec![reply]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.wait_for_screen("100% context left");
    tui.submit("first prompt");
    tui.wait_for_screen("All done.");
    tui.wait_for_screen("50% context left");
    tui.wait_for_screen("Worked for");
}

/// `/agents` lists the built-in agents and the project's own, through the
/// host's `agent/list`; `/agent`, its old name, says the new one.
#[tokio::test(flavor = "multi_thread")]
async fn agents_lists_the_sub_agents() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let agents = home.path().join(".koda/agents");
    std::fs::create_dir_all(&agents).unwrap();
    let reviewer = json!({
        "name": "reviewer",
        "description": "Reviews diffs for the project",
        "system_prompt": "Review.",
    });
    std::fs::write(agents.join("reviewer.json"), reviewer.to_string()).unwrap();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.submit("/agents");
    tui.wait_for_screen("Reviews diffs for the project [project]");
    tui.wait_for_screen("explore");
    // With the popup open, Enter on `/agent` runs `/agents`; with it closed,
    // `/agent` is no command: the name it had before is gone.
    tui.type_text("/agent");
    tui.wait_for_screen("List the sub-agents Koda can invoke");
    // Wait for Esc to close the popup before Enter: sent together, the
    // terminal reads them as one key (Alt+Enter) on a slow runner, the
    // popup stays open, and Enter runs `/agents` again.
    tui.type_text(ESC);
    tui.wait_for_screen_without("List the sub-agents Koda can invoke");
    tui.type_text("\r");
    tui.wait_for_screen("Unknown command: /agent.");
}

/// `/skills` lists the skills a person picks, through the host's
/// `skills/list`: built-in and the project's, not a model-only one, and it
/// names a skill file that didn't load. `/skills <query>` filters them (6g).
#[tokio::test(flavor = "multi_thread")]
async fn skills_lists_them_and_names_a_broken_file() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let skills = home.path().join(".koda/skills");
    let skill = |folder: &str, text: &str| {
        std::fs::create_dir_all(skills.join(folder)).unwrap();
        std::fs::write(skills.join(folder).join("SKILL.md"), text).unwrap();
    };
    skill(
        "deploy",
        "---\nname: deploy\ndescription: Ships the release\n---\nBody",
    );
    skill(
        "hidden",
        "---\nname: hidden\ndescription: Model only\nuser_invocable: false\n---\nBody",
    );
    skill("broken", "No frontmatter here.");
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    run_command(&mut tui, "/skills");
    tui.wait_for_screen("deploy \u{2014} Ships the release [project]");
    tui.wait_for_screen("code-review");
    // The line is long enough to wrap, somewhere between these two.
    tui.wait_for_screen("broken/SKILL.md:");
    tui.wait_for_screen("frontmatter block");
    assert!(!tui.screen().contains("Model only"), "{}", tui.screen());

    run_command(&mut tui, "/skills release");
    tui.wait_for_screen_that(
        |screen| screen.matches("Ships the release").count() == 2,
        "list deploy again",
    );
    assert!(
        tui.screen().matches("code-review").count() <= 1,
        "{}",
        tui.screen()
    );
    run_command(&mut tui, "/skills nothing-like-it");
    tui.wait_for_screen("No skills matching 'nothing-like-it'.");
}

/// `koda "prompt"` opens the TUI and sends the prompt, as `codex "prompt"`
/// does.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_given_to_koda_is_sent_when_the_tui_opens() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let tui = Tui::start_with_args(
        home.path(),
        &server.url(),
        &["say hello from the command line"],
        IDLE_HINT,
    );
    let sent = wait_for_model_call(&server, 1).await;
    assert!(sent.contains("say hello from the command line"), "{sent}");
    tui.wait_for_screen("All done.");
}

/// A file dropped on the terminal arrives as a bracketed paste of its
/// path: the input box shows an `[Image #1]` marker, as Claude Code's
/// does, and the prompt carries the image with the marker in its text.
#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_image_becomes_a_marker_and_reaches_the_model() {
    let server = scripted_model(vec![]).await;
    let home = home();
    // A local model that takes images.
    std::fs::write(
        home.path().join(".config/koda/config.toml"),
        "model_input_modalities = [\"text\", \"image\"]\n",
    )
    .unwrap();
    let shot = home.path().join("shot 1.png");
    std::fs::write(&shot, b"\x89PNG\r\n\x1a\nrest").unwrap();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    // As macOS Terminal drops a file: its path, spaces escaped.
    let dropped = shot.display().to_string().replace(' ', "\\ ");
    tui.paste(&format!("\x1b[200~{dropped} \x1b[201~"));
    tui.wait_for_screen("[Image #1]");
    assert!(
        !tui.screen().contains("shot"),
        "the path stayed:\n{}",
        tui.screen()
    );

    tui.submit(" what is this?");
    let sent = wait_for_model_call(&server, 1).await;
    assert!(sent.contains("[Image #1] what is this?"), "{sent}");
    assert!(sent.contains("data:image/png;base64,"), "no image: {sent}");
}

/// A large paste shows as `[Pasted text #1 +5 lines]`, as Claude Code's
/// does, and reaches the model where it was pasted, tagged as pasted. Up
/// brings the prompt back with its paste, so sending it again sends it.
#[tokio::test(flavor = "multi_thread")]
async fn a_large_paste_is_a_marker_sent_where_it_was_pasted() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    let log = (1..=5)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    tui.type_text("why does ");
    // Typed fast, the words are held as a paste for a moment, and a paste
    // that arrives meanwhile goes in ahead of them: wait for them to land.
    tui.wait_for_screen_that(
        |screen| input_box(screen).ends_with("whydoes"),
        "show the typed words in the input box",
    );
    tui.paste(&format!("\x1b[200~{log}\x1b[201~"));
    tui.wait_for_screen("[Pasted text #1 +5 lines]");
    assert!(!tui.screen().contains("line 3"), "{}", tui.screen());
    tui.submit_and_finish(" fail?", "All done.");

    // The body is JSON: quotes and newlines arrive escaped.
    let sent = wait_for_model_call(&server, 1).await;
    assert!(
        sent.contains(r#"why does <reference type=\"pasted\" chars=\"34\">\nline 1\n"#),
        "not where it was pasted: {sent}"
    );
    assert!(sent.contains(r#"line 5\n</reference> fail?"#), "{sent}");

    tui.type_text("\x1b[A");
    tui.wait_for_screen("[Pasted text #1 +5 lines]");
    tui.type_text("\r");
    let again = wait_for_model_call(&server, 2).await;
    assert_eq!(
        again.matches("line 5").count(),
        2,
        "the recalled prompt lost its paste: {again}"
    );
}

/// A reply that proposes a plan, as Plan's instructions ask.
fn proposed_plan() -> ResponseTemplate {
    sse(&[
        json!({"choices": [{"delta": {"content":
            "Here is the plan.\n\n<proposed_plan>\n# Greeting\n- Add a hello line\n</proposed_plan>\n"}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ])
}

/// The messages thread `id` has stored, as one string.
async fn stored_messages(home: &Path, id: &str) -> String {
    use koda_state::thread_store::ThreadStore;
    let db = koda_state::db::Database::init(&home.join(".config/koda"))
        .await
        .unwrap();
    db.load_all_messages(id)
        .await
        .unwrap()
        .iter()
        .filter_map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `/fork` copies the thread and switches to the copy, as Codex's `/fork`
/// does: the next prompt goes with the earlier history, and the original
/// doesn't get it.
#[tokio::test(flavor = "multi_thread")]
async fn fork_continues_in_a_copy() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    tui.submit_and_finish("pick a colour", "All done.");
    let source = {
        use koda_state::thread_store::ThreadStore;
        let project = std::fs::canonicalize(home.path()).unwrap();
        let db = koda_state::db::Database::init(&home.path().join(".config/koda"))
            .await
            .unwrap();
        db.list_threads(10, &project).await.unwrap()[0].id.clone()
    };
    run_command(&mut tui, "/fork");
    tui.wait_for_screen("Forked into \"Fork of pick a colour\"");
    tui.submit_and_finish("and another", "All done.");
    let sent = wait_for_model_call(&server, 2).await;
    assert!(sent.contains("pick a colour"), "history lost: {sent}");
    let fork = quit_and_read_thread_id(&mut tui);
    assert_ne!(fork, source);
    let original = stored_messages(home.path(), &source).await;
    assert!(!original.contains("and another"), "{original}");
    assert!(
        stored_messages(home.path(), &fork)
            .await
            .contains("and another")
    );
}

/// `koda fork --last "prompt"` forks the latest thread and sends the
/// prompt in the copy, as `codex fork --last` does; `koda fork` alone
/// opens the list, and the thread picked is forked.
#[tokio::test(flavor = "multi_thread")]
async fn koda_fork_opens_a_copy_of_the_last_or_the_picked_thread() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    tui.submit("delta topic please");
    tui.wait_for_screen("All done.");
    let source = quit_and_read_thread_id(&mut tui);

    let tui = Tui::start_with_args(
        home.path(),
        &server.url(),
        &["fork", "--last", "carry it on"],
        "thread resumed",
    );
    let sent = wait_for_model_call(&server, 2).await;
    assert!(sent.contains("delta topic please"), "history lost: {sent}");
    assert!(sent.contains("carry it on"), "{sent}");
    tui.wait_for_screen("All done.");
    let mut tui = tui;
    let fork = quit_and_read_thread_id(&mut tui);
    assert_ne!(fork, source);
    assert!(
        !stored_messages(home.path(), &source)
            .await
            .contains("carry it on")
    );

    let mut tui = Tui::start_with_args(home.path(), &server.url(), &["fork"], "Fork which thread?");
    highlight(&mut tui, "Fork of delta");
    tui.type_text("\r");
    tui.wait_for_screen("Forked into \"Fork of Fork of delta");
}

/// `koda --mode plan` opens the TUI in Plan, as `/plan` and `Shift+Tab`
/// reach it: a leftover check from 0.7.0, when Plan was for `koda exec`
/// only, refused it at startup.
#[tokio::test(flavor = "multi_thread")]
async fn mode_plan_opens_the_tui_in_plan() {
    let server = scripted_model(vec![proposed_plan()]).await;
    let home = home();
    let mut tui = Tui::start_with_args(home.path(), &server.url(), &["--mode", "plan"], IDLE_HINT);
    tui.wait_for_screen("PLAN");
    tui.submit("add a greeting");
    tui.wait_for_screen("Implement this plan?");
    let screen = tui.screen();
    assert!(screen.contains("Proposed plan"), "{screen}");
}

/// Notifications, as Codex sends them: with the terminal reported unfocused
/// (`ESC [ O`), an approval and the turn's end each post one; focused again
/// (`ESC [ I`), a turn's end posts nothing.
#[tokio::test(flavor = "multi_thread")]
async fn notifications_go_out_only_while_the_terminal_is_unfocused() {
    const OSC9: &str = "\x1b]9;";
    let server = scripted_model(vec![tool_calls(&[write_file("a.txt")])]).await;
    let home = home();
    let mut tui = Tui::start_with_args(
        home.path(),
        &server.url(),
        &["-c", "tui.notification_method=osc9"],
        IDLE_HINT,
    );

    tui.type_text("\x1b[O");
    let start = tui.output_len();
    tui.submit("first prompt");
    tui.wait_for_output_after(start, &format!("{OSC9}Approval requested: Bash"));
    tui.approve_until(|| home.path().join("a.txt").exists());
    tui.wait_for_output_after(start, &format!("{OSC9}All done."));

    tui.type_text("\x1b[I");
    let start = tui.output_len();
    tui.submit_and_finish("second prompt", "All done.");
    let after = String::from_utf8_lossy(&tui.output.lock().unwrap()[start..]).to_string();
    assert!(!after.contains(OSC9), "notified while focused: {after:?}");
}

/// `koda --worktree` opens the TUI in a new managed worktree, records the
/// thread in it, and says on exit where it stays.
#[tokio::test(flavor = "multi_thread")]
async fn worktree_opens_the_tui_in_a_new_checkout() {
    let server = scripted_model(vec![]).await;
    let home = home();
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "first",
        ],
    ] {
        let ok = std::process::Command::new("git")
            .args(&args)
            .current_dir(home.path())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }
    let mut tui = Tui::start_with_args(home.path(), &server.url(), &["--worktree"], IDLE_HINT);
    let root = home.path().join(".config/koda/worktrees");
    let checkout = std::fs::read_dir(&root)
        .unwrap()
        .flatten()
        .find(|entry| entry.path().is_dir())
        .expect("no worktree")
        .path()
        .join(home.path().file_name().unwrap());
    assert!(
        koda_git::worktree::owner(&checkout).unwrap().is_some(),
        "no thread recorded"
    );
    tui.type_text("/exit\r");
    assert!(tui.exits());
    tui.wait_for_output("The worktree stays at");
}

/// `koda fork <id> --worktree` opens a copy of the thread in a new managed
/// worktree of the repository it worked in, as `codex fork <id>
/// --worktree` does: the copy keeps the history, belongs to the checkout,
/// and is recorded in it; the original stays where it was.
#[tokio::test(flavor = "multi_thread")]
async fn fork_worktree_opens_the_copy_in_a_new_checkout() {
    let server = scripted_model(vec![]).await;
    let home = home();
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "first",
        ],
    ] {
        let ok = std::process::Command::new("git")
            .args(&args)
            .current_dir(home.path())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }
    let mut tui = Tui::start_with_model(home.path(), &server.url());
    tui.submit("delta topic please");
    tui.wait_for_screen("All done.");
    let source = quit_and_read_thread_id(&mut tui);

    // The start of the id, as `koda fork` takes one.
    let mut tui = Tui::start_with_args(
        home.path(),
        &server.url(),
        &["fork", &source[..8], "--worktree", "carry it on"],
        "thread resumed",
    );
    let sent = wait_for_model_call(&server, 2).await;
    assert!(sent.contains("delta topic please"), "history lost: {sent}");
    assert!(sent.contains("carry it on"), "{sent}");
    tui.wait_for_screen("All done.");
    let fork = quit_and_read_thread_id(&mut tui);
    assert_ne!(fork, source);
    tui.wait_for_output("The worktree stays at");

    let checkout = std::fs::read_dir(home.path().join(".config/koda/worktrees"))
        .unwrap()
        .flatten()
        .find(|entry| entry.path().is_dir())
        .expect("no worktree")
        .path()
        .join(home.path().file_name().unwrap());
    assert_eq!(
        koda_git::worktree::owner(&checkout).unwrap().as_deref(),
        Some(fork.as_str())
    );
    use koda_state::thread_store::ThreadStore;
    let db = koda_state::db::Database::init(&home.path().join(".config/koda"))
        .await
        .unwrap();
    let project_of = |info: Option<koda_state::thread_store::ThreadInfo>| {
        std::fs::canonicalize(info.unwrap().project_root.unwrap()).unwrap()
    };
    assert_eq!(
        project_of(db.get_thread(&fork).await.unwrap()),
        std::fs::canonicalize(&checkout).unwrap()
    );
    assert_eq!(
        project_of(db.get_thread(&source).await.unwrap()),
        std::fs::canonicalize(home.path()).unwrap()
    );
    assert!(
        !stored_messages(home.path(), &source)
            .await
            .contains("carry it on")
    );
}

/// Stops the shared server a test's TUI started, whatever happens.
struct StopServer<'a>(&'a Path);

impl Drop for StopServer<'_> {
    fn drop(&mut self) {
        let _ = std::process::Command::new(env!("CARGO_BIN_EXE_koda"))
            .args(["serve", "--stop"])
            .env("HOME", self.0)
            .env("XDG_CONFIG_HOME", self.0.join(".config"))
            .output();
    }
}

/// Stop the shared server under `home` and wait until its socket is gone,
/// so the next fake can take the socket.
fn run_koda_serve_stop(home: &Path) {
    drop(StopServer(home));
    let socket = home.join(".config/koda/serve/koda.sock");
    let deadline = Instant::now() + Duration::from_secs(10);
    while socket.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The TUI works on the shared server by default, as Codex's TUI uses its
/// daemon: it starts `koda serve` when none answers, the server outlives the
/// TUI, and the next TUI resumes the thread there. `--no-daemon` keeps the
/// host in the TUI's process, as do `-c` values.
#[tokio::test(flavor = "multi_thread")]
async fn the_tui_works_on_the_shared_server() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let _stop = StopServer(home.path());
    let socket = home.path().join(".config/koda/serve/koda.sock");

    let mut tui = Tui::start_shared(home.path(), &server.url(), &["--no-daemon"], IDLE_HINT);
    tui.submit_and_finish("in my own process", "All done.");
    tui.type_text("/exit\r");
    assert!(tui.exits());
    assert!(!socket.exists(), "--no-daemon starts no server");

    let mut tui = Tui::start_shared(home.path(), &server.url(), &[], IDLE_HINT);
    assert!(socket.exists(), "the TUI started koda serve");
    tui.submit_and_finish("on the shared server", "All done.");
    tui.type_text("/exit\r");
    assert!(tui.exits());
    assert!(socket.exists(), "the server outlives the TUI");

    // The next TUI resumes the thread on the server.
    let mut tui = Tui::start_shared(
        home.path(),
        &server.url(),
        &["resume", "--last", "and again"],
        "thread resumed",
    );
    let sent = wait_for_model_call(&server, 3).await;
    assert!(
        sent.contains("on the shared server"),
        "history lost: {sent}"
    );
    assert!(sent.contains("and again"), "{sent}");
    // The turn's end, not just its reply: `/exit` typed while a turn is
    // still finishing cancels it and waits out its grace (up to 5 s), which
    // on a slow runner outlasted `exits()`.
    tui.wait_for_screen_that(
        |screen| screen.contains("All done.") && !screen.contains(BUSY_PROMPT),
        "finish the resumed turn",
    );
    tui.type_text("/exit\r");
    assert!(tui.exits());
}

/// `koda archive` from another terminal while a window has the thread
/// open on the shared server: the command reaches that server, the window
/// says the thread was archived, and its next prompt isn't sent to it but
/// comes back with the way to unarchive it. After `koda unarchive`, the
/// same window goes on with the thread. Only the running TUI on the
/// shared server hears another client's `thread/archived`.
#[tokio::test(flavor = "multi_thread")]
async fn a_window_is_told_its_thread_was_archived_and_goes_on_once_unarchived() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let _stop = StopServer(home.path());
    let mut tui = Tui::start_shared(home.path(), &server.url(), &[], IDLE_HINT);
    tui.submit_and_finish("remember the colour", "All done.");
    let thread = {
        use koda_state::thread_store::ThreadStore;
        let project = std::fs::canonicalize(home.path()).unwrap();
        let db = koda_state::db::Database::init(&home.path().join(".config/koda"))
            .await
            .unwrap();
        db.list_threads(10, &project).await.unwrap()[0].id.clone()
    };
    let koda = |command: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_koda"))
            .arg("--project-root")
            .arg(home.path())
            .args([command, &thread[..8]])
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join(".config"))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "koda {command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    };

    assert_eq!(koda("archive"), format!("Archived thread {thread}."));
    tui.wait_for_screen("This thread was archived");
    tui.submit("and the shape");
    tui.wait_for_screen("is archived. Run `koda unarchive");
    assert_eq!(
        model_calls(&server).await.len(),
        1,
        "nothing went to the archived thread"
    );
    // The refusal is higher on the screen than the input box, and a frame
    // can arrive in pieces: wait for the box itself.
    tui.wait_for_screen_that(
        |screen| input_box(screen).contains("andtheshape"),
        "show the prompt back in the input box",
    );

    let restored = koda("unarchive");
    assert!(
        restored.starts_with("Unarchived thread ") && restored.contains(&thread),
        "{restored}"
    );
    // The prompt is still in the input box.
    let replies = tui.screen().matches("All done.").count();
    tui.type_text("\r");
    let sent = wait_for_model_call(&server, 2).await;
    assert!(sent.contains("remember the colour"), "history lost: {sent}");
    assert!(sent.contains("and the shape"), "{sent}");
    // The turn's reply, then no busy prompt, as `submit_and_finish` waits:
    // on a slow machine the busy prompt alone can be gone before it was
    // ever drawn, and `/exit` typed then goes to the running turn.
    tui.wait_for_screen_that(
        |screen| screen.matches("All done.").count() > replies && !screen.contains(BUSY_PROMPT),
        "finish the turn sent once unarchived",
    );
    tui.type_text("/exit\r");
    assert!(tui.exits());
}

/// `koda resume` of a thread whose turn runs on the shared server, in
/// another window, as a goal's does: the TUI opens it at once, from what
/// the resume answer says the thread runs with, and follows that turn. It
/// waited for a settings report the host sends only once the turn has
/// ended, and gave up after 15 s without starting. Only the shared server
/// can have a thread's turn running when a TUI opens it.
#[tokio::test(flavor = "multi_thread")]
async fn resuming_a_thread_with_a_running_turn_follows_it() {
    // A turn that runs until the test lets it end.
    let wait = (
        "Bash",
        json!({"command": "while [ ! -e go ]; do sleep 0.05; done"}),
    );
    let server = scripted_model(vec![tool_calls(&[wait])]).await;
    let home = home();
    let _stop = StopServer(home.path());

    let mut first = Tui::start_shared(home.path(), &server.url(), &[], IDLE_HINT);
    first.submit("keep going");
    wait_for_model_call(&server, 1).await;
    first.wait_for_screen(BUSY_PROMPT);

    let second = Tui::start_shared(
        home.path(),
        &server.url(),
        &["resume", "--last"],
        "thread resumed",
    );
    second.wait_for_screen(BUSY_PROMPT);
    std::fs::write(home.path().join("go"), "").unwrap();
    for tui in [&first, &second] {
        tui.wait_for_screen_that(
            |screen| screen.contains("All done.") && !screen.contains(BUSY_PROMPT),
            "finish the turn",
        );
    }
    for mut tui in [first, second] {
        tui.type_text("/exit\r");
        assert!(tui.exits());
    }
}

/// A thread at work in another window keeps its mode when `/resume` looks in
/// on it from Plan, as in Codex. Only the shared server can have a thread's
/// turn running when a TUI opens it.
#[tokio::test(flavor = "multi_thread")]
async fn resuming_a_thread_at_work_keeps_its_mode() {
    let wait = (
        "Bash",
        json!({"command": "while [ ! -e go ]; do sleep 0.05; done"}),
    );
    let server = scripted_model(vec![tool_calls(&[wait])]).await;
    let home = home();
    let _stop = StopServer(home.path());

    let mut first = Tui::start_shared(home.path(), &server.url(), &[], IDLE_HINT);
    first.submit("keep going");
    wait_for_model_call(&server, 1).await;
    first.wait_for_screen(BUSY_PROMPT);
    let thread = {
        use koda_state::thread_store::ThreadStore;
        let project = std::fs::canonicalize(home.path()).unwrap();
        let db = koda_state::db::Database::init(&home.path().join(".config/koda"))
            .await
            .unwrap();
        db.list_threads(10, &project).await.unwrap()[0].id.clone()
    };

    let mut second = Tui::start_shared(home.path(), &server.url(), &[], IDLE_HINT);
    second.submit("/plan");
    second.wait_for_screen("PLAN");
    second.submit(&format!("/resume {thread}"));
    second.wait_for_screen("AUTO");
    std::fs::write(home.path().join("go"), "").unwrap();
    for tui in [&first, &second] {
        tui.wait_for_screen_that(
            |screen| screen.contains("All done.") && !screen.contains(BUSY_PROMPT),
            "finish the turn",
        );
        assert!(tui.screen().contains("AUTO"), "{}", tui.screen());
    }
    for mut tui in [first, second] {
        tui.type_text("/exit\r");
        assert!(tui.exits());
    }
}

/// Plan chosen while the thread was archived holds for the next prompt, also
/// when another window opened the thread first, so that the prompt joins it.
#[tokio::test(flavor = "multi_thread")]
async fn plan_chosen_while_archived_holds_in_a_thread_opened_elsewhere() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let _stop = StopServer(home.path());
    let koda = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_koda"))
            .arg("--project-root")
            .arg(home.path())
            .args(args)
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join(".config"))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    };
    let mut first = Tui::start_shared(home.path(), &server.url(), &[], IDLE_HINT);
    first.submit_and_finish("remember the colour", "All done.");
    let thread = {
        use koda_state::thread_store::ThreadStore;
        let project = std::fs::canonicalize(home.path()).unwrap();
        let db = koda_state::db::Database::init(&home.path().join(".config/koda"))
            .await
            .unwrap();
        db.list_threads(10, &project).await.unwrap()[0].id.clone()
    };
    koda(&["archive", &thread[..8]]);
    first.wait_for_screen("This thread was archived");
    first.type_text("\x1b[Z");
    first.wait_for_screen("PLAN");
    koda(&["unarchive", &thread[..8]]);
    let mut second = Tui::start_shared(
        home.path(),
        &server.url(),
        &["resume", "--last"],
        "thread resumed",
    );
    second.wait_for_screen("AUTO");

    let replies = |tui: &Tui| tui.screen().matches("All done.").count();
    let before = [&first, &second].map(replies);
    first.submit("only look around");
    let sent = wait_for_model_call(&server, 2).await;
    assert!(sent.contains("Read-only thread"), "{sent}");
    // Both windows show the turn, and take `/exit` once it has ended there.
    for (tui, before) in [&first, &second].into_iter().zip(before) {
        tui.wait_for_screen("PLAN");
        tui.wait_for_screen_that(
            |screen| screen.matches("All done.").count() > before && !screen.contains(BUSY_PROMPT),
            "finish the turn",
        );
    }
    for tui in [&mut first, &mut second] {
        tui.type_text("/exit\r");
        assert!(tui.exits());
    }
}

/// Koda runs one version. A newer server isn't used or touched; an older
/// one is replaced, at once when nothing runs in it, and after asking when
/// a turn does: restarting now or waiting for it. A server from before
/// 0.7.13, which refuses while windows are open, gets a message saying how
/// to stop it.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_server_of_this_version_is_used() {
    let server = scripted_model(vec![]).await;
    let home = home();
    let _stop = StopServer(home.path());
    let socket = home.path().join(".config/koda/serve/koda.sock");
    let asked = || Arc::new(Mutex::new(Vec::new()));

    // Newer: left alone.
    let newer_asked = asked();
    let newer = old_server(
        &socket,
        "99.0.0",
        OldServer::Stops,
        Arc::clone(&newer_asked),
    );
    let mut tui = Tui::start_shared(
        home.path(),
        &server.url(),
        &[],
        "Koda was updated to 99.0.0",
    );
    assert!(tui.exits());
    assert!(
        newer_asked.lock().unwrap().is_empty(),
        "a newer server was asked to stop"
    );
    assert!(socket.exists());
    newer.abort();
    let _ = std::fs::remove_file(&socket);

    // A turn running: restart now.
    let now_asked = asked();
    let busy = old_server(&socket, "0.0.1", OldServer::Busy, Arc::clone(&now_asked));
    let mut tui = Tui::start_shared(
        home.path(),
        &server.url(),
        &[],
        "Restart Koda's server? [W/r/q]",
    );
    tui.type_text("r\r");
    tui.wait_for_output(IDLE_HINT);
    tui.submit_and_finish("after restarting now", "All done.");
    let _ = busy.await;
    // Asked if idle, then again once the user chose (a turn that finished
    // meanwhile needs no stopping), then told to stop.
    let sent = now_asked.lock().unwrap().clone();
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert_eq!(sent[0]["ifIdle"], true, "{sent:?}");
    assert_eq!(sent[1]["ifIdle"], true, "{sent:?}");
    assert!(sent[0]["forUpdate"].is_string(), "{sent:?}");
    assert_eq!(sent[2]["ifIdle"], false, "{sent:?}");
    assert_eq!(sent[2]["afterTurns"], false, "{sent:?}");
    tui.type_text("/exit\r");
    assert!(tui.exits());
    run_koda_serve_stop(home.path());

    // A turn running: wait for it (Enter is the default).
    let wait_asked = asked();
    let busy = old_server(&socket, "0.0.1", OldServer::Busy, Arc::clone(&wait_asked));
    let mut tui = Tui::start_shared(
        home.path(),
        &server.url(),
        &[],
        "Restart Koda's server? [W/r/q]",
    );
    tui.type_text("\r");
    tui.wait_for_output("Waiting for 1 working thread(s)");
    tui.wait_for_output(IDLE_HINT);
    let _ = busy.await;
    assert_eq!(
        wait_asked.lock().unwrap().last().unwrap()["afterTurns"],
        true
    );
    tui.type_text("/exit\r");
    assert!(tui.exits());
    run_koda_serve_stop(home.path());

    // Nothing running: replaced without asking.
    let idle = old_server(&socket, "0.0.1", OldServer::Stops, asked());
    let mut tui = Tui::start_shared(home.path(), &server.url(), &[], IDLE_HINT);
    tui.submit_and_finish("on a fresh server", "All done.");
    let _ = idle.await;
    assert!(
        socket.exists(),
        "the TUI started its own server in its place"
    );
    assert!(!tui.output_text().contains("Restart Koda's server?"));
    tui.type_text("/exit\r");
    assert!(tui.exits());
}

/// `/side` typed while a turn runs leaves the turn running, as Codex's
/// `/side` does, here on the shared server: the side question is answered
/// meanwhile, and on the way back the TUI follows the main turn to its end.
#[tokio::test(flavor = "multi_thread")]
async fn side_mid_turn_leaves_the_turn_running() {
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", |request| {
            let body = String::from_utf8_lossy(&request.body);
            if body.contains("side_conversation_boundary") {
                text_reply("Side answer.")
            } else if body.contains("slow task") {
                text_reply("Main finished.").set_delay(Duration::from_secs(8))
            } else {
                final_text()
            }
        })
        .await;
    let home = home();
    let _stop = StopServer(home.path());
    let mut tui = Tui::start_shared(home.path(), &server.url(), &[], IDLE_HINT);
    tui.submit("slow task");
    wait_for_model_call(&server, 1).await;
    tui.wait_for_screen(BUSY_PROMPT);

    run_command(&mut tui, "/side quick question");
    tui.wait_for_screen("side conversation");
    tui.wait_for_screen("Side answer.");
    tui.wait_for_screen_without(BUSY_PROMPT);
    assert!(
        !tui.screen().contains("Main finished."),
        "the main turn showed in the side conversation"
    );

    tui.type_text(CTRL_C);
    tui.wait_for_screen("Back in the main thread");
    tui.wait_for_screen("Main finished.");
    tui.wait_for_screen_without(BUSY_PROMPT);
    tui.type_text("/exit\r");
    assert!(tui.exits());
}

// ── /goal ───────────────────────────────────────────────────────────────

/// `/goal` sets a goal; the TUI follows the turns Koda starts on it by
/// itself until the model marks it complete, and then nothing more runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_goal_runs_turn_after_turn_until_complete() {
    let server = scripted_model(vec![
        text_reply("Made some progress."),
        tool_calls(&[("UpdateGoal", json!({"status": "complete"}))]),
        text_reply("The release is out."),
    ])
    .await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.submit("/goal Ship the release");
    tui.wait_for_screen("Goal set: Ship the release");
    // Koda's own turns are shown as they run.
    tui.wait_for_screen("Made some progress.");
    tui.wait_for_screen("Goal complete");
    tui.wait_for_screen("The release is out.");
    let first = wait_for_model_call(&server, 1).await;
    assert!(
        first.contains("Continue working toward the active thread goal"),
        "{first}"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        model_calls(&server).await.len(),
        3,
        "nothing after complete"
    );

    tui.wait_for_screen_without(BUSY_PROMPT);
    tui.submit("/goal");
    tui.wait_for_screen("Goal (complete): Ship the release");
}

/// With `goal_judge = "evaluator"`, each check's verdict shows as it comes,
/// and a met goal is complete.
#[tokio::test(flavor = "multi_thread")]
async fn the_evaluators_verdicts_show_until_the_goal_is_met() {
    let server = scripted_model(vec![
        text_reply("Made some progress."),
        text_reply(r#"{"ok": false, "reason": "Lint still fails.", "impossible": false}"#),
        text_reply("Lint is clean now."),
        text_reply(r#"{"ok": true, "reason": "Lint is clean."}"#),
    ])
    .await;
    let home = home();
    let mut tui = Tui::start_with_args(
        home.path(),
        &server.url(),
        &["-c", "goal_judge=evaluator"],
        IDLE_HINT,
    );

    tui.submit("/goal Make lint clean");
    tui.wait_for_screen("Goal check: not met yet. Lint still fails.");
    tui.wait_for_screen("Goal check: met. Lint is clean.");
    tui.wait_for_screen("Goal complete");
    assert!(
        !tui.screen().contains(r#""ok""#),
        "the check's answer isn't shown as a reply: {}",
        tui.screen()
    );
}

/// A background command that exits starts a turn by itself, as Claude
/// Code's do, and the TUI shows the exit and the turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_background_command_that_exits_starts_a_turn() {
    let server = scripted_model(vec![
        // It runs until the test makes `go`: a command that exits while the
        // turn that started it still runs is told to that turn instead.
        tool_calls(&[(
            "Bash",
            json!({"command": "until [ -e go ]; do sleep 0.05; done; echo built", "background": true}),
        )]),
        text_reply("Started the build."),
        text_reply("The build finished."),
    ])
    .await;
    let home = home();
    let mut tui = Tui::start_with_args(home.path(), &server.url(), &["--mode", "auto"], IDLE_HINT);

    tui.submit("build it in the background");
    tui.wait_for_screen_that(
        |screen| screen.contains("Started the build.") && !screen.contains(BUSY_PROMPT),
        "finish the turn that started the build",
    );
    std::fs::write(home.path().join("go"), "").unwrap();
    tui.wait_for_screen(
        "Background command exited (code 0): until [ -e go ]; do sleep 0.05; done; echo built",
    );
    tui.wait_for_screen("The build finished.");
    tui.wait_for_screen_without(BUSY_PROMPT);
    assert_eq!(model_calls(&server).await.len(), 3);
}

/// `/goal pause`, typed while one of a goal's turns runs, stops the goal once
/// that turn ends.
#[tokio::test(flavor = "multi_thread")]
async fn goal_pause_mid_turn_stops_the_goal() {
    let server = scripted_model(vec![text_reply("Working on it.")]).await;
    // The turn's reply waits at the gate until the goal is paused: a turn
    // that ended first would be followed by the goal's next one.
    let gate = server
        .gate("Continue working toward the active thread goal")
        .await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &gate.url());

    tui.submit("/goal Keep the docs current");
    tui.wait_for_screen("Goal set: Keep the docs current");
    wait_for_model_call(&server, 1).await;
    tui.wait_for_screen(BUSY_PROMPT);
    tui.submit("/goal pause");
    tui.wait_for_screen("Goal paused.");
    gate.release();
    tui.wait_for_screen("Working on it.");
    tui.wait_for_screen_without(BUSY_PROMPT);
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        model_calls(&server).await.len(),
        1,
        "a paused goal starts no turn"
    );
}

/// Ctrl+D during a goal's turn pauses the goal before Koda quits, as Codex
/// pauses it before it exits, so the thread resumed doesn't go on with it.
#[tokio::test(flavor = "multi_thread")]
async fn ctrl_d_during_a_goals_turn_pauses_the_goal() {
    let server = scripted_model(vec![text_reply("Never read.")]).await;
    // Never released: the turn runs until it is stopped.
    let gate = server
        .gate("Continue working toward the active thread goal")
        .await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &gate.url());
    tui.submit("/goal Keep the docs current");
    wait_for_model_call(&server, 1).await;
    tui.wait_for_screen(BUSY_PROMPT);
    tui.type_text(CTRL_D);
    assert!(tui.exits(), "koda stayed up after Ctrl+D during a turn");
    let thread = resume_hint_thread_id(&tui);

    let mut tui = Tui::start_with_args(home.path(), &gate.url(), &["--resume", &thread], IDLE_HINT);
    tui.wait_for_screen("thread resumed");
    tui.submit("/goal");
    tui.wait_for_screen("paused");
}

/// `$` opens a list of skills, as Codex's picker does; picking one puts
/// `$name` in the message, and the model gets the skill's instructions
/// with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_skill_picked_with_dollar_reaches_the_model() {
    let server = scripted_model(vec![text_reply("Checked.")]).await;
    let home = home();
    let skill = home.path().join(".koda/skills/checklist");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: checklist\ndescription: The release checklist\n---\nRun every test first.\n",
    )
    .unwrap();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.type_text("use $che");
    tui.wait_for_screen("$checklist");
    tui.wait_for_screen("The release checklist");
    tui.type_text("\r");
    tui.wait_for_screen("use $checklist");
    tui.submit("now");
    tui.wait_for_screen("Checked.");
    let sent = wait_for_model_call(&server, 1).await;
    assert!(sent.contains("<name>checklist</name>"), "{sent}");
    assert!(sent.contains("Run every test first."), "{sent}");
}

/// `@` lists skills before files, as Codex's `@` does, and picking one puts
/// `$name` in the message.
#[tokio::test(flavor = "multi_thread")]
async fn at_lists_skills_too() {
    let server = scripted_model(vec![text_reply("Checked.")]).await;
    let home = home();
    let skill = home.path().join(".koda/skills/checklist");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: checklist\ndescription: The release checklist\n---\nRun every test first.\n",
    )
    .unwrap();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.type_text("use @checkl");
    tui.wait_for_screen("Files, skills and resources");
    tui.wait_for_screen("$checklist");
    tui.type_text("\r");
    tui.wait_for_screen("use $checklist");
    tui.submit("now");
    tui.wait_for_screen("Checked.");
    let sent = wait_for_model_call(&server, 1).await;
    assert!(sent.contains("Run every test first."), "{sent}");
}

/// `@` lists the files the server's `fuzzyFileSearch` finds anywhere in
/// the project, folders and all, and picking one puts its path in the
/// message.
#[tokio::test(flavor = "multi_thread")]
async fn at_lists_files_the_server_finds() {
    let server = scripted_model(vec![]).await;
    let home = home();
    std::fs::create_dir_all(home.path().join("deep/nested/dir")).unwrap();
    std::fs::write(home.path().join("deep/nested/dir/needle_file.rs"), "").unwrap();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.type_text("look at @needlef");
    tui.wait_for_screen("deep/nested/dir/needle_file.rs");
    tui.type_text("\r");
    tui.wait_for_screen("look at @deep/nested/dir/needle_file.rs");
}

/// `/rewind 1` takes the last turn out of the conversation and puts its
/// prompt back in the input box; sent again, the model doesn't see the old
/// reply, as after Codex's backtrack.
#[tokio::test(flavor = "multi_thread")]
async fn rewind_takes_the_last_turn_out() {
    let reply = |text: &str| {
        sse(&[
            json!({"choices": [{"delta": {"content": text}}]}),
            json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        ])
    };
    let server = scripted_model(vec![reply("First reply."), reply("Old reply.")]).await;
    let home = home();
    let mut tui = Tui::start_with_model(home.path(), &server.url());

    tui.submit_and_finish("first prompt", "First reply.");
    tui.submit_and_finish("second prompt", "Old reply.");
    tui.submit("/rewind 1");
    tui.wait_for_screen("Took the last turn out");
    // The note can be drawn while the `/rewind` menu still covers the input
    // box: wait for the box itself (a slow macOS runner, CI 2026-11-27).
    tui.wait_for_screen_that(
        |screen| input_box(screen).contains("secondprompt"),
        "show the prompt back in the input box",
    );
    tui.type_text("\r");
    let sent = wait_for_model_call(&server, 3).await;
    assert!(sent.contains("first prompt"), "{sent}");
    assert!(sent.contains("second prompt"), "{sent}");
    assert!(!sent.contains("Old reply."), "{sent}");
}

/// Read `master` without blocking until its output has `text`, or panic
/// after `limit`; what was read so far is returned.
fn read_until(master: &mut File, text: &str, limit: Duration) -> String {
    use std::os::fd::AsRawFd;
    // SAFETY: `master` is an open descriptor.
    unsafe {
        let flags = libc::fcntl(master.as_raw_fd(), libc::F_GETFL);
        libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    let deadline = Instant::now() + limit;
    let mut seen = Vec::new();
    let mut chunk = [0u8; 4096];
    while Instant::now() < deadline {
        match master.read(&mut chunk) {
            Ok(n @ 1..) => seen.extend_from_slice(&chunk[..n]),
            _ => std::thread::sleep(Duration::from_millis(20)),
        }
        if plain_text(&String::from_utf8_lossy(&seen)).contains(text) {
            return String::from_utf8_lossy(&seen).into_owned();
        }
    }
    panic!("never saw {text:?}");
}

/// The pid of the process the shell `sh` started.
fn koda_under(sh: u32) -> i32 {
    let found = Command::new("pgrep")
        .args(["-P", &sh.to_string()])
        .output()
        .expect("pgrep");
    String::from_utf8_lossy(&found.stdout)
        .lines()
        .next()
        .and_then(|pid| pid.trim().parse().ok())
        .expect("koda under the shell")
}

/// Whether `child` exits within `limit`.
fn exits_within(child: &mut Child, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// When its terminal goes away, koda gets the hangup and ends: here, as when
/// a test run is killed before it can stop the TUI. The TUI must not hold
/// its own terminal's controlling end, or the terminal never closes, nothing
/// reads it, and the TUI (with the shared server it keeps open) runs on.
#[test]
fn koda_ends_when_its_terminal_goes_away() {
    let home = home();
    let (mut child, mut master) = spawn_on_pty(
        home.path(),
        &["--provider", "lmstudio", "--base-url", NO_SERVER],
        Some("stub-model"),
        true,
    );
    read_until(&mut master, IDLE_HINT, Duration::from_secs(30));
    drop(master);
    let ended = exits_within(&mut child, Duration::from_secs(10));
    if !ended {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(ended, "koda kept running after its terminal closed");
}

/// `koda` on a pty while the model's command runs in it: `sleep <mark>1` as a
/// job of `sleep <mark>2`.
struct Busy {
    koda: Child,
    /// Reads the terminal until its sender is dropped, then closes it.
    terminal: Option<(std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>)>,
    sleeps: String,
    _server: FakeLlmServer,
}

impl Busy {
    /// Start `koda` with `args` and wait for the command.
    async fn start(home: &Path, args: &[&str], mark: &str) -> Self {
        let sleeps = format!("sleep {mark}");
        let server = scripted_model(vec![bash(&format!("{sleeps}1 & {sleeps}2"))]).await;
        let url = server.url();
        let mut command = Command::new(env!("CARGO_BIN_EXE_koda"));
        command.args(args);
        let flags = [
            "--mode",
            "auto",
            "--provider",
            "lmstudio",
            "--base-url",
            &url,
        ];
        let (koda, mut master) = spawn_on_pty_from(command, home, &flags, Some("stub-model"), true);
        // Reads what koda writes, so it never waits on its terminal, until
        // the terminal is closed.
        let (terminal, closed) = std::sync::mpsc::channel::<()>();
        let reader = std::thread::spawn(move || {
            use std::os::fd::AsRawFd;
            use std::sync::mpsc::{RecvTimeoutError, TryRecvError};
            // SAFETY: `master` is open.
            unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
            let mut chunk = [0u8; 4096];
            loop {
                let gone = match master.read(&mut chunk) {
                    Ok(1..) => closed.try_recv() == Err(TryRecvError::Disconnected),
                    _ => {
                        let wait = closed.recv_timeout(Duration::from_millis(20));
                        wait == Err(RecvTimeoutError::Disconnected)
                    }
                };
                if gone {
                    return;
                }
            }
        });
        let busy = Self {
            koda,
            terminal: Some((terminal, reader)),
            sleeps,
            _server: server,
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        while !running(&format!("{}1", busy.sleeps)) || !running(&format!("{}2", busy.sleeps)) {
            assert!(Instant::now() < deadline, "the command never ran");
            std::thread::sleep(Duration::from_millis(50));
        }
        busy
    }

    /// Wait for koda to end, and for its command with it; koda's exit code.
    fn ends(mut self, how: &str) -> Option<i32> {
        let ended = exits_within(&mut self.koda, Duration::from_secs(30));
        if !ended {
            let _ = self.koda.kill();
        }
        let status = self.koda.wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while running(&self.sleeps) {
            if Instant::now() >= deadline {
                let _ = Command::new("pkill")
                    .args(["-9", "-f", &self.sleeps])
                    .status();
                panic!("{how}: the command ran on after koda");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(ended, "{how}: koda ran on");
        status.code()
    }

    fn close_terminal(&mut self) {
        if let Some((open, reader)) = self.terminal.take() {
            drop(open);
            reader.join().unwrap();
        }
    }
}

/// A closed terminal or a `kill` ends the command Koda runs, and its jobs,
/// with Koda: the TUI with its host in this process, and `koda exec`. The
/// commands have a thread of their own, so nothing else would end them.
/// (`koda exec` on signals alone is in `headless_interrupt_test.rs`. On the
/// shared server a command goes on when a TUI closes.)
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_terminal_or_a_kill_ends_the_running_command() {
    let home = home();
    let mut exec = Busy::start(home.path(), &["exec", "go"], "7201").await;
    exec.close_terminal();
    assert_eq!(exec.ends("exec, terminal closed"), Some(129));

    let mut tui = Busy::start(home.path(), &["go"], "7202").await;
    tui.close_terminal();
    tui.ends("TUI, terminal closed");

    let tui = Busy::start(home.path(), &["go"], "7203").await;
    // SAFETY: sending a signal to koda.
    unsafe { libc::kill(tui.koda.id() as i32, libc::SIGTERM) };
    assert_eq!(tui.ends("TUI, SIGTERM"), Some(143));
}

/// SIGTERM ends koda even when its terminal takes no more output (nobody
/// reads it: a stalled SSH session, a hung terminal): putting the terminal
/// back is tried, not waited on forever.
#[test]
fn koda_ends_on_sigterm_while_its_terminal_takes_no_output() {
    use std::os::fd::AsRawFd;
    let home = home();
    // Run by a shell, as in a terminal: the shell leads the session, so
    // koda leaving doesn't wait on the terminal as its leader would.
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", "\"$@\"; exit $?", "sh", env!("CARGO_BIN_EXE_koda")]);
    let (mut sh, mut master) = spawn_on_pty_from(
        shell,
        home.path(),
        &["--provider", "lmstudio", "--base-url", NO_SERVER],
        Some("stub-model"),
        true,
    );
    read_until(&mut master, IDLE_HINT, Duration::from_secs(30));
    let koda = koda_under(sh.id());
    // Type until the screen it redraws fills what the terminal holds: from
    // here on nothing reads it.
    let line = "the quick brown fox jumps over the lazy dog ".repeat(4);
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        // SAFETY: `master` is open and `line` is valid for its length.
        let wrote = unsafe { libc::write(master.as_raw_fd(), line.as_ptr().cast(), line.len()) };
        if wrote < 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    // SAFETY: sending a signal to koda.
    unsafe { libc::kill(koda, libc::SIGTERM) };
    // Gone once the shell has reaped it. (The shell itself, leading the
    // thread, then waits for the terminal's output to drain as it leaves,
    // until the terminal closes.)
    let deadline = Instant::now() + Duration::from_secs(10);
    // SAFETY: signal 0 only asks whether `koda` is there.
    while unsafe { libc::kill(koda, 0) } == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    // SAFETY: as above.
    let ended = unsafe { libc::kill(koda, 0) } != 0;
    drop(master);
    if !ended {
        // SAFETY: sending a signal to koda.
        unsafe { libc::kill(koda, libc::SIGKILL) };
        let _ = sh.kill();
    }
    let _ = sh.wait();
    assert!(ended, "koda kept running after SIGTERM");
}

/// `/schedule` lists the jobs with their next run and what came of the last
/// one, runs and pauses one by the beginning of its name, and removes it by the
/// whole.
#[tokio::test(flavor = "multi_thread")]
async fn schedule_shows_and_removes_the_jobs() {
    use koda_state::db::jobs::{JobSchedule, JobStatus, NewJob};
    let server = scripted_model(vec![final_text()]).await;
    let home = home();
    let project = home.path().join("weather-app");
    std::fs::create_dir_all(&project).unwrap();
    let db = koda_state::db::Database::init(&home.path().join(".config/koda"))
        .await
        .unwrap();
    let new = NewJob {
        name: "Update dependencies".into(),
        prompt: "Update what is safe to update.".into(),
        description: None,
        until: None,
        request: None,
        schedule: JobSchedule::Cron("0 10 * * 1".into()),
        // Far off, so that only the test starts it.
        next_run_at: Some(4_955_000_000),
        thread_id: None,
        created_by: None,
        folder: project.to_string_lossy().into_owned(),
        provider: "lm-studio".into(),
        base_url: Some(server.url()),
        model: "stub-model".into(),
        effort: None,
    };
    let id = db.create_job(new, 0).await.unwrap().id;
    let _stop = StopServer(home.path());
    let mut tui = Tui::start_shared(home.path(), &server.url(), &[], IDLE_HINT);
    tui.submit("/schedule");
    tui.wait_for_screen("Mondays at 10:00 AM \u{b7} weather-app \u{b7} next");
    tui.submit("/schedule run update");
    tui.wait_for_screen("Running \"Update dependencies\" now.");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let ended = |runs: Vec<koda_state::db::jobs::JobRun>| runs.iter().any(|r| r.ended_at.is_some());
    while !ended(db.list_runs(&id, None, 1).await.unwrap()) {
        assert!(std::time::Instant::now() < deadline, "{}", tui.screen());
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    tui.submit("/schedule");
    tui.wait_for_screen("Last run ");
    tui.wait_for_screen("(/resume ");
    tui.submit("/schedule pause update");
    tui.wait_for_screen("Paused \"Update dependencies\".");
    assert_eq!(db.list_jobs().await.unwrap()[0].status, JobStatus::Paused);
    tui.submit("/schedule remove update");
    tui.wait_for_screen("type its whole name");
    tui.submit("/schedule remove update dependencies");
    tui.wait_for_screen("Removed \"Update dependencies\".");
    assert!(db.list_jobs().await.unwrap().is_empty());
}
