//! Sub-agents: their requests in the main thread, and stopping one.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crossterm::event::KeyCode;
use koda_client::ServerEvent;
use koda_test_utils::network::{FakeLlmServer, ResponseTemplate};
use koda_test_utils::openai::{text, tool_calls};
use serde_json::{Value, json};

use super::{
    asked_write, assert_no_more_calls, assert_stopped, ctrl, esc, go, is_turn_started, read_until,
    start_turn, wait_for_go,
};
use crate::test_tui::{BUSY_PROMPT, Driver, TestTui};

/// A sub-agent's reply that calls one tool as call `id`: its assistant
/// message, sent as the request asks ([`reply_to`]).
fn sub_agent_call(id: &str, name: &str, args: Value) -> Value {
    json!({"role": "assistant", "tool_calls": [{
        "id": id,
        "type": "function",
        "function": {"name": name, "arguments": args.to_string()},
    }]})
}

/// `message` as the reply to `body`: streamed for a sub-agent on the main
/// loop (a blocking one), whole for one that doesn't stream (a background
/// one, until it runs the main loop too).
fn reply_to(body: &Value, message: &Value) -> ResponseTemplate {
    if body["stream"] == json!(true) {
        return koda_test_utils::openai::sse_message(message, 30, 3);
    }
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"message": message, "finish_reason": "stop"}],
    }))
}

/// The main agent's replies in order, then "All done."; a sub-agent's
/// replies in order, then "Sub-agent done.". A sub-agent's request is told
/// apart by its tools ([`koda_test_utils::openai::is_sub_agent_request`]).
async fn model_with_a_sub_agent(main: Vec<ResponseTemplate>, sub: Vec<Value>) -> FakeLlmServer {
    let server = FakeLlmServer::spawn().await;
    let (main_next, sub_next) = (AtomicUsize::new(0), AtomicUsize::new(0));
    server
        .mount_fn("POST", r".*/chat/completions$", move |request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
            if !koda_test_utils::openai::is_sub_agent_request(&body) {
                return main
                    .get(main_next.fetch_add(1, Ordering::SeqCst))
                    .cloned()
                    .unwrap_or_else(|| text("All done."));
            }
            let message = sub
                .get(sub_next.fetch_add(1, Ordering::SeqCst))
                .cloned()
                .unwrap_or_else(|| json!({"role": "assistant", "content": "Sub-agent done."}));
            reply_to(&body, &message)
        })
        .await;
    server
}

/// The main agent hands `args` to a sub-agent.
fn delegate(args: Value) -> ResponseTemplate {
    tool_calls(&[("call_0", "InvokeAgent", args)])
}

/// A model whose main agent has the `task` sub-agent write `a.txt`, in the
/// background if `background`. A background agent first runs a command
/// that waits for the test's `go`, and asks after it: the test calls
/// [`go`] once the turn that started the agent has ended. A reply delayed
/// by a second stood for that before, and a busy runner's turn could take
/// longer.
async fn a_sub_agent_writes_a_file(background: bool) -> FakeLlmServer {
    let mut args = json!({"agent_name": "task", "prompt": "write a.txt"});
    let mut sub = vec![sub_agent_call("sub_write", "Bash", asked_write("a.txt"))];
    if background {
        args["run_in_background"] = json!(true);
        sub.insert(0, sub_agent_call("sub_wait", "Bash", wait_for_go()));
    }
    model_with_a_sub_agent(vec![delegate(args)], sub).await
}

/// A sub-agent asks in the main thread, as in Claude Code and Codex: the
/// request names it, and `y` lets its write run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_sub_agents_request_names_it_and_y_approves_it() {
    let tui = TestTui::start_on(a_sub_agent_writes_a_file(false).await).await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        driver.wait_for_screen("task asks").await;
        let screen = driver.screen();
        assert!(screen.contains("[esc] reject"), "{screen}");
        driver.press(KeyCode::Char('y'));
        driver.wait_for_screen("All done.").await;
        assert!(
            driver.project.path().join("a.txt").exists(),
            "the approved write didn't run"
        );
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// Esc on a sub-agent's request refuses that one call; the sub-agent and the
/// turn go on (Claude Code).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn esc_refuses_a_sub_agents_call_and_the_turn_goes_on() {
    let tui = TestTui::start_on(a_sub_agent_writes_a_file(false).await).await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        driver.wait_for_screen("task asks").await;
        driver.key(esc());
        driver.wait_for_screen("All done.").await;
        assert!(
            !driver.project.path().join("a.txt").exists(),
            "the refused write ran"
        );
        let sub_agent_heard = driver.model_call(3).await;
        assert!(
            sub_agent_heard.contains("User rejected this action."),
            "{sub_agent_heard}"
        );
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// A background agent may ask after the turn that started it has ended: the
/// idle TUI shows its request, and `y` answers it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_background_agent_asks_while_the_tui_is_idle() {
    let tui = TestTui::start_on(a_sub_agent_writes_a_file(true).await).await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        // The turn has ended: now the agent may ask.
        driver
            .wait_for_screen_that(
                |screen| screen.contains("All done.") && !screen.contains(BUSY_PROMPT),
                "end the turn that started the agent",
            )
            .await;
        go(&driver);
        // The request itself: a bare "asks" is also in a path with
        // "tasks" in it, such as the folder the TUI shows at the top.
        driver.wait_for_screen("[n] reject").await;
        let screen = driver.screen();
        assert!(
            screen.contains("All done.") && !screen.contains(BUSY_PROMPT),
            "asked before the turn ended: {screen}"
        );
        assert!(
            screen.contains("task a"),
            "names the agent and its id: {screen}"
        );
        assert!(!screen.contains("[f] feedback"), "{screen}");
        driver.press(KeyCode::Char('y'));
        let written = driver.project.path().join("a.txt");
        driver
            .wait_until(|| written.exists(), "the approved write runs")
            .await;
        driver
    })
    .await;
}

/// Ctrl+C with a background agent's request on screen stops the turn and leaves
/// the request: the agent outlives the turn. It was closed unanswered, and the
/// agent waited for good.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn ctrl_c_leaves_a_background_agents_request() {
    let args = json!({
        "agent_name": "task", "prompt": "write a.txt", "run_in_background": true,
    });
    let hold = json!({"command": "while [ ! -e never ]; do sleep 0.05; done"});
    let main = vec![delegate(args), tool_calls(&[("call_1", "Bash", hold)])];
    let sub = vec![sub_agent_call("sub_write", "Bash", asked_write("a.txt"))];
    let tui = TestTui::start_on(model_with_a_sub_agent(main, sub).await).await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        driver.wait_for_screen("while [ ! -e never ]").await;
        driver.wait_for_screen("[n] reject").await;
        driver.key(super::ctrl('c'));
        driver.wait_for_screen("Interrupted").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver.wait_for_screen("[n] reject").await;
        driver.press(KeyCode::Char('y'));
        let written = driver.project.path().join("a.txt");
        driver
            .wait_until(|| written.exists(), "the approved write runs")
            .await;
        driver
    })
    .await;
}

/// Esc while a sub-agent works stops the turn and the sub-agent, and nothing
/// starts another turn. The sub-agent's last status reaches the TUI after
/// the turn has stopped, which the TUI reads at idle; a finished
/// background agent used to start a turn there (#1349).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn esc_during_a_sub_agent_starts_no_other_turn() {
    let invoke = tool_calls(&[(
        "call_0",
        "InvokeAgent",
        json!({"agent_name": "explore", "prompt": "look around"}),
    )]);
    // A sub-agent runs the main loop, so its call streams.
    let slow = text("too late").set_delay(Duration::from_secs(10));
    let tui = TestTui::start(vec![invoke, slow]).await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        let sent = driver.model_call(2).await;
        assert!(
            sent.contains("look around"),
            "not the sub-agent's call: {sent}"
        );
        driver.stop_turn(esc()).await;

        assert_no_more_calls(&driver, 2).await;
        assert_stopped(&driver, 2).await;
        driver
    })
    .await;
}

/// Whether `message` is a request of the host's, an approval say.
pub(super) fn is_request(message: &ServerEvent) -> bool {
    matches!(message, ServerEvent::Request(_))
}

/// A background agent's request that the TUI hasn't read when a prompt
/// goes out is shown during that prompt's turn. It was dropped with the
/// messages from before the turn, and the agent waited for good.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_background_agents_request_as_a_prompt_goes_out_is_shown() {
    let mut tui = TestTui::start_on(a_sub_agent_writes_a_file(true).await).await;
    start_turn(&tui.ctx, "first prompt").await;
    // The agent asks once that turn has ended (it waits for `go` until
    // then); none of it has been read when the next prompt goes out.
    let mut unread = read_until(&mut tui.ctx, is_turn_completed).await;
    go(&tui.driver);
    unread.extend(read_until(&mut tui.ctx, is_request).await);
    tui.ctx.held.extend(unread);
    tui.ctx.pending_command = Some("second prompt".to_string());

    tui.run(async |driver: Driver| {
        driver.wait_for_screen("[n] reject").await;
        driver.press(KeyCode::Char('y'));
        let written = driver.project.path().join("a.txt");
        driver
            .wait_until(|| written.exists(), "the approved write runs")
            .await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// A background agent's request that comes while a prompt waits to join a
/// turn Koda has just started is shown. It was dropped while the TUI looked
/// for that turn's start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_background_agents_request_while_joining_a_turn_is_shown() {
    let mut tui = TestTui::start_on(a_sub_agent_writes_a_file(true).await).await;
    start_turn(&tui.ctx, "first prompt").await;
    // The agent asks once the first turn has ended: it waits for `go`.
    read_until(&mut tui.ctx, is_turn_completed).await;
    go(&tui.driver);
    let asked = read_until(&mut tui.ctx, is_request).await;
    let request = asked.last().cloned().unwrap();
    // Koda starts a turn; the prompt that went out meanwhile joins it once
    // its start comes, after the agent's request.
    start_turn(&tui.ctx, "second prompt").await;
    let started = read_until(&mut tui.ctx, is_turn_started).await;
    tui.ctx.held.push_back(request);
    tui.ctx.held.push_back(started.last().cloned().unwrap());
    let (turn_id, sent) = tui.ctx.next_turn_started().await.unwrap();
    // The turn's start comes back first with what followed it, so a prompt
    // that can't join (its steer refused) hands it all back to the idle loop.
    assert_eq!(
        sent.first()
            .and_then(|first| crate::tui_context::turn_started(first, &tui.ctx.thread.id)),
        Some(turn_id.as_str())
    );
    tui.ctx.hold_first(sent);

    tui.run(async |driver: Driver| {
        driver.wait_for_screen("[n] reject").await;
        driver.press(KeyCode::Char('y'));
        let written = driver.project.path().join("a.txt");
        driver
            .wait_until(|| written.exists(), "the approved write runs")
            .await;
        driver
    })
    .await;
}

/// Whether `message` is a `turn/completed`.
fn is_turn_completed(message: &ServerEvent) -> bool {
    matches!(
        message,
        ServerEvent::Notification(koda_client::protocol::ServerNotification::TurnCompleted(_))
    )
}

/// A background agent's request kept for the return from `/side` survives
/// the main turn ending: the host withdraws a turn's own requests with
/// `serverRequest/resolved`, never an agent's, which outlives the turn. The
/// end of the turn cleared it, and the agent waited for good.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_background_agents_request_kept_in_a_side_conversation_outlives_the_turn() {
    let mut tui = TestTui::start_on(a_sub_agent_writes_a_file(true).await).await;
    start_turn(&tui.ctx, "first prompt").await;
    // The agent asks once the first turn has ended: it waits for `go`.
    let mut read = read_until(&mut tui.ctx, is_turn_completed).await;
    go(&tui.driver);
    read.extend(read_until(&mut tui.ctx, is_request).await);
    let request = read.iter().find(|m| is_request(m)).cloned().unwrap();
    let completed = read.iter().find(|m| is_turn_completed(m)).cloned().unwrap();

    let main = tui.ctx.thread.clone();
    let settings = tui.ctx.settings.clone();
    tui.ctx.side = Some(crate::tui_context::side::SideState::new(
        main,
        settings,
        Some("main-turn".to_string()),
    ));
    assert!(tui.ctx.note_main_thread(&request));
    assert!(tui.ctx.note_main_thread(&completed));
    let side = tui.ctx.side.as_ref().unwrap();
    assert_eq!(side.main_turn, None);
    assert_eq!(side.waiting.len(), 1, "the agent's request was dropped");
}

/// The panel below the prompt, as Claude Code's subagent panel: `↓` on an
/// empty prompt focuses a running sub-agent's row, Enter opens its own
/// thread, what is typed there goes to it at its next step (as in
/// Claude Code), and Ctrl+C on an empty prompt returns to the
/// main thread, whose turn went on meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_running_sub_agent_opens_from_the_panel_and_takes_a_message() {
    let server = model_with_a_sub_agent(
        vec![delegate(
            json!({"agent_name": "explore", "prompt": "look around"}),
        )],
        vec![sub_agent_call("sub_wait", "Bash", wait_for_go())],
    )
    .await;
    let tui = TestTui::start_on(server).await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        // Its row says it runs its command: its thread has started.
        driver
            .wait_for_screen_that(
                |screen| screen.contains("explore") && screen.contains("while"),
                "the sub-agent runs its command",
            )
            .await;
        driver.press(KeyCode::Down);
        driver.wait_for_screen("Enter to open").await;
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("explore (sub-agent)").await;
        driver.wait_for_screen("look around").await;
        driver.type_keys("Also count the files.");
        driver.wait_for_screen("Also count the files.").await;
        driver.press(KeyCode::Enter);
        // Its turn has the message.
        driver.wait_for_screen("Next: Also count the files.").await;
        go(&driver);
        // Its next request, after its command, carries the message.
        let heard = driver.model_call(3).await;
        assert!(heard.contains("Also count the files."), "{heard}");
        driver.wait_for_screen("Sub-agent done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver.key(ctrl('c'));
        driver.wait_for_screen("Back in the main thread.").await;
        driver.wait_for_screen("All done.").await;
        driver
    })
    .await;
}

/// Ctrl+C on the empty prompt of a running sub-agent's thread goes back to
/// the main thread and stops nothing: the agent and the turn that called
/// it go on, as after the agent has finished. It used to stop the agent, as
/// Esc does, so there was no way back while it ran.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn ctrl_c_in_a_running_sub_agents_thread_goes_back_and_stops_nothing() {
    let server = model_with_a_sub_agent(
        vec![delegate(
            json!({"agent_name": "explore", "prompt": "look around"}),
        )],
        vec![sub_agent_call("sub_wait", "Bash", wait_for_go())],
    )
    .await;
    let tui = TestTui::start_on(server).await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        driver
            .wait_for_screen_that(
                |screen| screen.contains("explore") && screen.contains("while"),
                "the sub-agent runs its command",
            )
            .await;
        driver.press(KeyCode::Down);
        driver.wait_for_screen("Enter to open").await;
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("explore (sub-agent)").await;
        driver.wait_for_screen("Message explore...").await;
        // The agent still waits on its command: its turn runs.
        driver.key(ctrl('c'));
        driver.wait_for_screen("Back in the main thread.").await;
        // Nothing stopped: the agent finishes and the main turn ends on
        // its own reply.
        go(&driver);
        // The main agent's second request carries the sub-agent's own
        // answer, not word that it was stopped.
        let heard = driver.model_call(4).await;
        assert!(heard.contains("Sub-agent done."), "{heard}");
        driver.wait_for_screen("All done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        let screen = driver.screen();
        assert!(!screen.contains(crate::test_tui::INTERRUPTED), "{screen}");
        driver
    })
    .await;
}

/// Back in the main thread from a running sub-agent's thread, `↓` still
/// finds the agent and Enter opens it again. The TUI had stopped following
/// the main turn to open the agent, which dropped the turn's rows, and the
/// agent had started before it came back, so the panel was empty while the
/// agent ran (found in the 0.8.9 manual tests). The rows now come from the
/// host whenever the TUI follows a turn already running, as Codex's TUI
/// backfills its agent list from the server on a switch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn back_from_a_running_sub_agent_the_panel_opens_it_again() {
    let server = model_with_a_sub_agent(
        vec![delegate(
            json!({"agent_name": "explore", "prompt": "look around"}),
        )],
        vec![sub_agent_call("sub_wait", "Bash", wait_for_go())],
    )
    .await;
    let tui = TestTui::start_on(server).await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        driver
            .wait_for_screen_that(
                |screen| screen.contains("explore") && screen.contains("while"),
                "the sub-agent runs its command",
            )
            .await;
        driver.press(KeyCode::Down);
        driver.wait_for_screen("Enter to open").await;
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("explore (sub-agent)").await;
        driver.wait_for_screen("Message explore...").await;
        driver.key(ctrl('c'));
        driver.wait_for_screen("Back in the main thread.").await;
        // The agent still runs: its row is back, and opens again.
        driver.press(KeyCode::Down);
        driver.wait_for_screen("Enter to open").await;
        let screen = driver.screen();
        assert!(screen.contains("explore"), "{screen}");
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("explore (sub-agent)").await;
        driver.wait_for_screen("Message explore...").await;
        driver.key(ctrl('c'));
        driver.wait_for_screen("Back in the main thread.").await;
        go(&driver);
        driver.wait_for_screen("All done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// Whether the host still has thread `id`.
pub(super) async fn stored(ctx: &crate::tui_context::TuiContext, id: &str) -> bool {
    use koda_client::protocol::methods::ThreadRead;
    use koda_client::protocol::thread::ThreadReadParams;
    ctx.client
        .request::<ThreadRead>(ThreadReadParams {
            thread_id: id.to_string(),
            include_turns: false,
        })
        .await
        .is_ok()
}

/// The connection lost while the TUI shows a running sub-agent's thread:
/// back in the main thread, the agent's thread is still there, as leaving
/// it with Ctrl+C keeps it. Reconnecting took the view for a side
/// conversation and deleted the agent's thread, which the main thread's
/// records point at. The test TUI's host runs in its process, with nothing
/// to reconnect to, so the test runs what `reconnect` does on either side
/// of the new connection, on the connection the TUI has.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_reconnect_in_a_sub_agents_thread_goes_back_and_keeps_it() {
    use koda_client::protocol::methods::ThreadList;
    use koda_client::protocol::thread::ThreadListParams;
    let server = model_with_a_sub_agent(
        vec![delegate(
            json!({"agent_name": "explore", "prompt": "look around"}),
        )],
        vec![sub_agent_call("sub_wait", "Bash", wait_for_go())],
    )
    .await;
    let mut tui = TestTui::start_on(server).await;
    let main = tui.ctx.thread.id.clone();
    start_turn(&tui.ctx, "first prompt").await;
    // The agent's thread, once the host lists it.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let agent = loop {
        let listed = tui
            .ctx
            .client
            .request::<ThreadList>(ThreadListParams {
                parent_thread_id: Some(main.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        if let Some(child) = listed.data.first() {
            break child.id.clone();
        }
        assert!(std::time::Instant::now() < deadline, "no sub-agent thread");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let target = crate::child_activity::PanelTarget::Agent {
        name: "explore".to_string(),
        thread: Some(agent.clone()),
        id: None,
    };
    // A switch made during the turn, which the host applies as it ends.
    tui.ctx.mode = koda_client::protocol::state::TrustMode::Plan;
    tui.ctx.enter_agent(target, None).await;
    assert!(tui.ctx.in_agent_view());

    let left = tui
        .ctx
        .leave_side_for_reconnect()
        .expect("it left the view");
    assert_eq!(tui.ctx.thread.id, main, "the thread to resume");
    assert_eq!(
        tui.ctx.mode,
        koda_client::protocol::state::TrustMode::Plan,
        "the switch made before the agent's view was undone"
    );
    tui.ctx.back_in_main_after_reconnect(left).await;
    assert!(tui.ctx.side.is_none());
    assert_eq!(tui.ctx.host_thread, main);
    assert!(
        stored(&tui.ctx, &agent).await,
        "the agent's thread was deleted"
    );

    tui.run(async |driver: Driver| {
        driver
            .wait_for_screen("while explore's thread was open. Back in the main thread")
            .await;
        go(&driver);
        driver.wait_for_screen("All done.").await;
        driver
    })
    .await;
}

/// A sub-agent's thread has an input box of its own, as Codex keeps each
/// agent's thread view: it starts as `[tui] vim_mode_default` says, a switch
/// there (as `/vim` makes) leaves the main thread's as it was, and going
/// back to the agent gives its box back as it was left. The test leaves the
/// view the way a lost connection does, the one this host in the test's
/// process allows; Ctrl+C takes the same step out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_sub_agents_thread_has_its_own_vim_mode() {
    use koda_client::protocol::methods::ThreadList;
    use koda_client::protocol::thread::ThreadListParams;
    let server = model_with_a_sub_agent(
        vec![delegate(
            json!({"agent_name": "explore", "prompt": "look around"}),
        )],
        vec![sub_agent_call("sub_wait", "Bash", wait_for_go())],
    )
    .await;
    let mut tui = TestTui::start_with(
        server,
        tempfile::tempdir().unwrap(),
        "[tui]\nvim_mode_default = true\n",
    )
    .await;
    let main = tui.ctx.thread.id.clone();
    start_turn(&tui.ctx, "first prompt").await;
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let agent = loop {
        let listed = tui
            .ctx
            .client
            .request::<ThreadList>(ThreadListParams {
                parent_thread_id: Some(main.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        if let Some(child) = listed.data.first() {
            break child.id.clone();
        }
        assert!(std::time::Instant::now() < deadline, "no sub-agent thread");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let target = || crate::child_activity::PanelTarget::Agent {
        name: "explore".to_string(),
        thread: Some(agent.clone()),
        id: None,
    };
    // The main thread's box with vim off, as `/vim` leaves it.
    tui.ctx.textarea.set_vim_enabled(false);
    tui.ctx.enter_agent(target(), None).await;
    assert!(tui.ctx.in_agent_view());
    assert!(
        tui.ctx.textarea.is_vim_enabled(),
        "the agent's box starts as the config says"
    );
    // Off in the agent's box, as `/vim` there turns it.
    tui.ctx.textarea.set_vim_enabled(false);
    let left = tui
        .ctx
        .leave_side_for_reconnect()
        .expect("it left the view");
    tui.ctx.back_in_main_after_reconnect(left).await;
    assert!(
        !tui.ctx.textarea.is_vim_enabled(),
        "the main thread's box as it was"
    );
    tui.ctx.textarea.set_vim_enabled(true);
    tui.ctx.enter_agent(target(), None).await;
    assert!(
        !tui.ctx.textarea.is_vim_enabled(),
        "the agent's box as it was left"
    );
    let left = tui
        .ctx
        .leave_side_for_reconnect()
        .expect("it left the view");
    tui.ctx.back_in_main_after_reconnect(left).await;
    assert!(
        tui.ctx.textarea.is_vim_enabled(),
        "the main thread's box as it was"
    );

    tui.run(async |driver: Driver| {
        go(&driver);
        driver.wait_for_screen("All done.").await;
        driver
    })
    .await;
}

/// `x` on a running sub-agent's row stops it alone, as Claude Code's
/// panel does: the turn that called it goes on, told it was stopped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn x_on_a_sub_agents_row_stops_it_and_the_turn_goes_on() {
    let server = model_with_a_sub_agent(
        vec![delegate(
            json!({"agent_name": "explore", "prompt": "look around"}),
        )],
        vec![sub_agent_call("sub_wait", "Bash", wait_for_go())],
    )
    .await;
    let tui = TestTui::start_on(server).await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        driver
            .wait_for_screen_that(
                |screen| screen.contains("explore") && screen.contains("while"),
                "the sub-agent runs its command",
            )
            .await;
        driver.press(KeyCode::Down);
        driver.wait_for_screen("Enter to open").await;
        driver.press(KeyCode::Char('x'));
        driver.wait_for_screen("All done.").await;
        // The main agent's next request says its sub-agent was stopped.
        let told = driver.model_call(3).await;
        assert!(told.contains("[stopped"), "{told}");
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// A background agent's row below the prompt comes and goes as the host
/// says (`thread/backgroundTerminals/changed`): the TUI lists the thread
/// once when it opens it and never asks again, as Claude Code's panel
/// follows its `background_tasks_changed`. It asked every second before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_background_agents_row_comes_and_goes_as_the_host_says() {
    let args = json!({"agent_name": "task", "prompt": "wait for go", "run_in_background": true});
    let server = model_with_a_sub_agent(
        vec![delegate(args)],
        vec![sub_agent_call("sub_wait", "Bash", wait_for_go())],
    )
    .await;
    let tui = TestTui::start_on(server).await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        // The hint row is there only while a background row is.
        driver
            .wait_for_screen_that(
                |screen| {
                    screen.contains("All done.")
                        && !screen.contains(BUSY_PROMPT)
                        && screen.contains("/stop to stop")
                },
                "list the agent once its turn has ended",
            )
            .await;
        go(&driver);
        driver
            .wait_for_screen_that(
                |screen| !screen.contains("/stop to stop") && !screen.contains(BUSY_PROMPT),
                "drop the agent's row once it has finished",
            )
            .await;
        driver
    })
    .await;
}
