//! Stopping a turn, and what comes back after it.

use std::time::{Duration, Instant};

use crossterm::event::KeyCode;
use koda_test_utils::openai::{text, tool_calls};
use serde_json::json;

use super::{
    STOPPED, asked_write, assert_stopped, ctrl, esc, go, running, start_turn, wait_for_go,
};
use crate::test_tui::{BUSY_PROMPT, Driver, TestTui, input_box};

/// Esc at a question the model asked stops the turn; the half-typed answer
/// isn't sent, and the next turn hears the call was stopped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn esc_stops_the_turn_at_a_question() {
    let tui = TestTui::start(vec![
        tool_calls(&[("call_1", "AskUser", json!({"question": "Which one?"}))]),
        text("All done."),
    ])
    .await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        driver.wait_for_screen("Which one?").await;
        driver.type_keys("half an answer");
        driver.stop_turn(esc()).await;
        let sent = assert_stopped(&driver, 1).await;
        assert!(sent.contains(STOPPED), "no word of the stop: {sent}");
        assert!(!sent.contains("half an answer"), "{sent}");
        driver
    })
    .await;
}

/// Esc at an MCP server's form cancels it, as the dialog says: the server
/// hears so and its tool answers, and the turn goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn esc_cancels_an_mcp_servers_form_and_the_turn_goes_on() {
    const SERVER: &str = r#"while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"booking","version":"0.1.0"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"book","description":"Book a slot","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      call=$id
      printf '{"jsonrpc":"2.0","id":900,"method":"elicitation/create","params":{"mode":"form","message":"Which date?","requestedSchema":{"type":"object","properties":{"date":{"type":"string"}}}}}\n'
      IFS= read -r reply
      action=$(printf '%s\n' "$reply" | sed -n 's/.*"action":"\([a-z]*\)".*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"the user said %s"}]}}\n' "$call" "$action" ;;
  esac
done
"#;
    let project = tempfile::tempdir().unwrap();
    let script = project.path().join("server.sh");
    std::fs::write(&script, SERVER).unwrap();
    let config = format!(
        "[mcp_servers.booking]\ncommand = \"sh\"\nargs = [{:?}]\n",
        script.display().to_string()
    );
    let server = koda_test_utils::openai::model(vec![
        tool_calls(&[("call_1", "booking__book", json!({}))]),
        text("All done."),
    ])
    .await;
    let tui = TestTui::start_with(server, project, &config).await;
    tui.run(async |driver: Driver| {
        driver.submit("book a slot").await;
        driver.wait_for_screen("Esc to cancel").await;
        driver.key(esc());
        let sent = driver.model_call(2).await;
        assert!(sent.contains("the user said cancel"), "{sent}");
        driver.wait_for_screen("All done.").await;
        driver
    })
    .await;
}

/// Esc while typing the feedback of a rejection stops the turn; the
/// half-typed reason isn't sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn esc_stops_the_turn_while_typing_feedback() {
    let tui = TestTui::start(vec![
        tool_calls(&[("call_1", "Bash", asked_write("a.txt"))]),
        text("All done."),
    ])
    .await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        driver.wait_for_screen("[n] reject").await;
        driver.press(KeyCode::Char('f'));
        driver.type_keys("half a reason");
        driver.stop_turn(esc()).await;
        let sent = assert_stopped(&driver, 1).await;
        assert!(sent.contains(STOPPED), "no word of the stop: {sent}");
        assert!(!sent.contains("half a reason"), "{sent}");
        assert!(!driver.project.path().join("a.txt").exists());
        driver
    })
    .await;
}

/// Esc at the loop cap's "Continue?" stops the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn esc_stops_the_turn_at_the_loop_cap() {
    let project = tempfile::tempdir().unwrap();
    let agents = project.path().join(".koda/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("default.json"),
        json!({"name": "default", "system_prompt": "Test.", "max_iterations": 1}).to_string(),
    )
    .unwrap();
    let server = koda_test_utils::openai::model(vec![
        tool_calls(&[("call_1", "List", json!({}))]),
        text("All done."),
    ])
    .await;
    let tui = TestTui::start_in(server, project).await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        driver.wait_for_screen("Hard cap reached. Continue?").await;
        driver.stop_turn(esc()).await;
        assert_stopped(&driver, 1).await;
        driver
    })
    .await;
}

/// Tab while a turn runs queues the text for after it: the running turn
/// never sees it, the next one starts with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn tab_queues_text_for_after_the_turn() {
    // The turn runs a command that waits for the test's `go`, so it lasts
    // until the text is queued, however slow the runner. A reply delayed by
    // 2 s, then 8 s, was the time to type and press Tab: on a busy macOS
    // runner the turn ended first and Tab found nothing to queue behind
    // (CI, 2026-11-27).
    let held = tool_calls(&[("call_0", "Bash", wait_for_go())]);
    let tui = TestTui::start(vec![held, text("All done."), text("All done.")]).await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        driver.model_call(1).await;
        driver.type_keys("queued text");
        driver.press(KeyCode::Tab);
        driver.wait_for_screen("Queued:").await;
        // Queued: now the turn may end.
        go(&driver);
        let sent = driver.model_call(3).await;
        assert!(sent.contains("queued text"), "{sent}");
        for step in [1, 2] {
            let earlier = driver.model_call(step).await;
            assert!(
                !earlier.contains("queued text"),
                "the queued text reached the running turn: {earlier}"
            );
        }
        driver
    })
    .await;
}

/// Enter on a command that starts a turn of its own queues it: it runs once
/// the turn is over, in its place, and never reaches the model as text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn enter_queues_a_command_for_after_the_turn() {
    let held = tool_calls(&[("call_0", "Bash", wait_for_go())]);
    let replies = vec![held, text("All done."), text("No findings."), text("Bye.")];
    let tui = TestTui::start(replies).await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        driver.model_call(1).await;
        driver.type_keys("/review look at the wording");
        driver.press(KeyCode::Enter);
        driver
            .wait_for_screen("Queued: /review look at the wording")
            .await;
        driver.type_keys("queued text");
        driver.press(KeyCode::Tab);
        driver.wait_for_screen("Queued: queued text").await;
        go(&driver);
        let review = driver.model_call(3).await;
        assert!(review.contains("look at the wording"), "{review}");
        let last = driver.model_call(4).await;
        assert!(last.contains("queued text"), "{last}");
        for sent in [driver.model_call(2).await, review, last] {
            assert!(!sent.contains("/review look"), "{sent}");
        }
        driver
    })
    .await;
}

/// A stop sends nothing queued: the queued text comes back to the input box.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_stop_hands_queued_text_back() {
    // Typed and queued before the approval shows (its keys would answer the
    // approval instead): the turn first runs a command that waits for the
    // test's `go`, and asks only after it.
    let held = tool_calls(&[("call_0", "Bash", wait_for_go())]);
    let asks = tool_calls(&[("call_1", "Bash", asked_write("a.txt"))]);
    let tui = TestTui::start(vec![held, asks]).await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        driver.model_call(1).await;
        driver.type_keys("queued text");
        driver.press(KeyCode::Tab);
        driver.wait_for_screen("Queued:").await;
        // Queued: now the turn may go on to its approval.
        go(&driver);
        driver.wait_for_screen("[n] reject").await;
        driver.stop_turn(ctrl('c')).await;

        // The turn's two steps, and nothing after the stop.
        assert_eq!(driver.model_calls().await, 2);
        driver.wait_for_screen("Not sent to the model").await;
        let screen = driver.screen();
        assert!(input_box(&screen).contains("queuedtext"), "{screen}");
        // Empty the box for the Ctrl+D that ends the run.
        driver.key(ctrl('u'));
        driver
            .wait_for_screen_that(|s| !input_box(s).contains("queued"), "empty the box")
            .await;
        driver
    })
    .await;
}

/// A message with a file, a paste and an image joins the running turn; one a
/// stop comes before goes back to the input box with all of them, and Enter
/// sends it whole.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn attachments_join_the_turn_and_come_back_on_a_stop() {
    let mut tui = TestTui::start(vec![
        tool_calls(&[("call_0", "Bash", wait_for_go())]),
        tool_calls(&[("call_1", "Bash", json!({"command": "sleep 37"}))]),
        text("All done."),
    ])
    .await;
    std::fs::write(tui.driver.project.path().join("notes.txt"), "PAPAYA-42\n").unwrap();
    // In the box as the turn starts: a turn's keys can't reach a clipboard here.
    tui.ctx.attach_image(crate::input::ImageData {
        media_type: "image/png".into(),
        base64: "AA==".into(),
    });
    start_turn(&tui.ctx, "first prompt").await;
    tui.driver.model_call(1).await;
    let log = "a line of the log\n".repeat(40);
    tui.run(async |driver: Driver| {
        driver.wait_for_screen(BUSY_PROMPT).await;
        // Read into the running turn: its next call has the file.
        driver.type_keys(" and @notes.txt");
        driver.press(KeyCode::Enter);
        driver
            .wait_for_screen("Next: [Image #1] and @notes.txt")
            .await;
        go(&driver);
        let sent = driver.model_call(2).await;
        assert!(sent.contains("PAPAYA-42"), "{sent}");
        assert!(sent.contains("An image was attached here"), "{sent}");

        // Sent, and the turn stopped before its next call.
        driver.type_keys("why @notes.txt ");
        driver.paste(&log);
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("Next: why @notes.txt").await;
        driver.stop_turn(esc()).await;
        driver.wait_for_screen("Not sent to the model").await;
        driver
            .wait_for_screen_that(
                |screen| input_box(screen).contains("[Pastedtext#1+40lines]"),
                "show the message back in the input box, its paste a marker",
            )
            .await;
        driver.press(KeyCode::Enter);
        let sent = driver.model_call(3).await;
        assert_eq!(sent.matches("PAPAYA-42").count(), 2, "{sent}");
        assert!(sent.contains("a line of the log"), "{sent}");
        driver.wait_for_screen("All done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// `/stop` runs during a turn, as Codex's does, and the turn goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn stop_works_during_a_turn() {
    // 36 s: no other test sleeps that long, so pgrep finds only this one.
    let started = tool_calls(&[(
        "call_0",
        "Bash",
        json!({"command": "sleep 36", "background": true}),
    )]);
    // The turn goes on with a command that waits for the test's `go`, so it
    // is still running when `/stop` has been typed and answered, however
    // slow the runner. A reply delayed by 5 s was that time before.
    let held = tool_calls(&[("call_1", "Bash", wait_for_go())]);
    let tui = TestTui::start(vec![started, held, text("All done.")]).await;
    tui.run(async |driver: Driver| {
        driver.submit("start it").await;
        driver.approve_until(|| running("sleep 36")).await;
        driver.model_call(2).await;
        driver.submit("/stop").await;
        driver.wait_for_screen("Stopped 1 background task.").await;
        let screen = driver.screen();
        assert!(screen.contains(BUSY_PROMPT), "{screen}");
        // The kill has been sent; the process is gone once the kernel gets
        // to it, which a busy runner may take a while over.
        let deadline = Instant::now() + Duration::from_secs(20);
        while running("sleep 36") {
            assert!(Instant::now() < deadline, "/stop left it running");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Stopped, and the turn still ran: now it may end.
        go(&driver);
        driver.wait_for_screen("All done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// Esc or Ctrl+C during a turn on an active goal pauses the goal, as
/// Codex's TUI does, so no other turn starts on it, and a later resume
/// doesn't go on with it by itself; `/goal resume` does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn stopping_a_goal_turn_pauses_the_goal() {
    use koda_client::protocol::goal::{GoalStatus, SessionGoalGetParams, SessionGoalSetParams};
    use koda_client::protocol::methods::{SessionGoalGet, SessionGoalSet};
    for key in [esc(), ctrl('c')] {
        let tui = TestTui::start(vec![
            tool_calls(&[("call_1", "Bash", wait_for_go())]),
            text("(no more replies)"),
        ])
        .await;
        let requests = tui.ctx.client.request_handle();
        let session = tui.ctx.session.id.clone();
        requests
            .request::<SessionGoalSet>(SessionGoalSetParams {
                session_id: session.clone(),
                objective: Some("Ship it".to_string()),
                ..Default::default()
            })
            .await
            .unwrap();
        tui.run(async |driver: Driver| {
            driver.model_call(1).await;
            driver.wait_for_screen(BUSY_PROMPT).await;
            driver.stop_turn(key).await;
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let goal = requests
                    .request::<SessionGoalGet>(SessionGoalGetParams {
                        session_id: session.clone(),
                    })
                    .await
                    .unwrap()
                    .goal
                    .unwrap();
                if goal.status == GoalStatus::Paused {
                    break;
                }
                assert!(Instant::now() < deadline, "{key:?}: {:?}", goal.status);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            go(&driver);
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(driver.model_calls().await, 1, "{key:?}");
            driver
        })
        .await;
    }
}

/// A prompt with an image that joined a goal's turn comes back whole when the
/// turn is stopped before the model took it, its marker still one piece.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_prompt_that_joined_a_goals_turn_comes_back_on_a_stop() {
    use koda_client::protocol::goal::SessionGoalSetParams;
    use koda_client::protocol::methods::SessionGoalSet;
    let mut tui = TestTui::start(vec![
        tool_calls(&[("call_1", "Bash", wait_for_go())]),
        text("(no more replies)"),
    ])
    .await;
    let set = SessionGoalSetParams {
        session_id: tui.ctx.session.id.clone(),
        objective: Some("Ship it".to_string()),
        ..Default::default()
    };
    let requests = tui.ctx.client.request_handle();
    requests.request::<SessionGoalSet>(set).await.unwrap();
    // Koda's turn runs, unseen by the TUI yet, as the prompt is sent.
    tui.driver.model_call(1).await;
    tui.ctx.attach_image(crate::input::ImageData {
        media_type: "image/png".into(),
        base64: "AA==".into(),
    });
    let prompt = format!("{} first", tui.ctx.textarea.text());
    tui.ctx.textarea.set_text_clearing_elements("");
    tui.ctx.pending_command = Some(prompt);
    tui.run(async |driver: Driver| {
        driver.wait_for_screen(BUSY_PROMPT).await;
        driver.stop_turn(esc()).await;
        driver.wait_for_screen("Not sent to the model").await;
        driver
            .wait_for_screen_that(
                |screen| input_box(screen).contains("[Image#1]first"),
                "show the prompt back in the input box",
            )
            .await;
        // One Backspace at the marker takes all of it.
        for _ in 0.." first".len() {
            driver.press(KeyCode::Backspace);
        }
        driver.press(KeyCode::Backspace);
        driver
            .wait_for_screen_that(|s| !input_box(s).contains("Image"), "take the marker off")
            .await;
        assert_eq!(driver.model_calls().await, 1);
        driver
    })
    .await;
}
