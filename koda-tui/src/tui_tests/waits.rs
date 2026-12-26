//! The host's messages in order, none lost to a wait: a turn Koda starts
//! as the TUI changes a setting or compacts is followed, with its
//! approvals, and the thread's settings are mirrored whenever the host
//! reports them.

use koda_client::protocol::goal::ThreadGoalSetParams;
use koda_client::protocol::methods::ThreadGoalSet;
use koda_test_utils::openai::{model, text, tool_calls};
use serde_json::json;

use super::{
    asked_write, go, is_turn_started, models_listing, read_until, start_turn, wait_for_go,
};
use crate::test_tui::{BUSY_PROMPT, Driver, TestTui};
use crate::tui_context::settings::ModelScope;

/// The status bar: the screen's last line.
fn status_bar(screen: &str) -> &str {
    screen.lines().last().unwrap_or_default()
}

/// Shift+Tab just as Koda starts a turn on the thread's goal: the host
/// applies the mode once that turn ends, and the TUI follows the turn, with
/// its approval. It once waited out the settings report and dropped what
/// came meanwhile, the turn's start and its approval with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn shift_tab_as_a_goal_turn_starts_follows_that_turn() {
    let mut tui = TestTui::start(vec![
        tool_calls(&[("call_1", "Bash", asked_write("a.txt"))]),
        tool_calls(&[("call_2", "UpdateGoal", json!({"status": "complete"}))]),
        text("Goal reached."),
    ])
    .await;
    // Koda starts a turn on the goal while the TUI is idle...
    tui.ctx
        .client
        .request::<ThreadGoalSet>(ThreadGoalSetParams {
            thread_id: tui.ctx.thread.id.clone(),
            objective: Some("Write a.txt".to_string()),
            ..Default::default()
        })
        .await
        .unwrap();
    tui.driver.model_call(1).await;
    // ...as Shift+Tab sends the mode.
    tui.ctx.mode = crate::mode::next(tui.ctx.mode);
    tui.ctx.send_mode().await;

    tui.run(async |driver: Driver| {
        let written = driver.project.path().join("a.txt");
        driver.approve_until(|| written.exists()).await;
        driver.wait_for_screen("Goal reached.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// `/model` just as a turn starts that the TUI didn't start: the host
/// changes the model once the turn ends, and the status bar shows it then,
/// from the host's report.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_model_change_as_a_turn_starts_shows_once_it_ends() {
    let server = model(vec![
        tool_calls(&[("call_1", "Bash", wait_for_go())]),
        text("Main done."),
    ])
    .await;
    server
        .mount_ok("GET", r".*/models$", models_listing("stub-picked"))
        .await;
    let mut tui = TestTui::start_on(server).await;
    start_turn(&tui.ctx, "first prompt").await;
    tui.driver.model_call(1).await;
    tui.ctx
        .change_model("stub-picked", ModelScope::Thread)
        .await;

    tui.run(async |driver: Driver| {
        driver.wait_for_screen(BUSY_PROMPT).await;
        let screen = driver.screen();
        assert!(screen.contains("Model: stub-picked"), "{screen}");
        assert!(!status_bar(&screen).contains("stub-picked"), "{screen}");
        go(&driver);
        driver.wait_for_screen("Main done.").await;
        driver
            .wait_for_screen_that(
                |screen| status_bar(screen).contains("stub-picked"),
                "show the new model in the status bar",
            )
            .await;
        driver
    })
    .await;
}

/// `/compact` just as Koda starts a turn on the thread: the TUI says so
/// and follows that turn, with its approval. The turn's start was dropped
/// before the compaction went out, and its approval while the TUI waited
/// for the compaction, which the host runs after the turn: both hung.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn compact_as_a_turn_starts_follows_that_turn() {
    let mut tui = TestTui::start(vec![
        tool_calls(&[("call_1", "Bash", asked_write("a.txt"))]),
        text("Main done."),
    ])
    .await;
    start_turn(&tui.ctx, "first prompt").await;
    // Its start is there for the TUI, not read yet, when `/compact` goes.
    let unread = read_until(&mut tui.ctx, is_turn_started).await;
    tui.ctx.held.extend(unread);
    tui.ctx.pending_command = Some("/compact".to_string());

    tui.run(async |driver: Driver| {
        driver
            .wait_for_screen("/compact runs once Koda is idle")
            .await;
        let written = driver.project.path().join("a.txt");
        driver.approve_until(|| written.exists()).await;
        driver.wait_for_screen("Main done.").await;
        // Then the compaction runs, on a thread with little to compact.
        driver.wait_for_screen("Not compacting").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// `/review` just as Koda starts a turn on the goal, as one queued during the
/// turn before meets it: it runs once that turn has ended, with what was
/// pasted into it, ahead of what is queued behind it. It was dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_review_as_a_goal_turn_starts_waits_for_it() {
    let mut tui = TestTui::start(vec![
        tool_calls(&[("call_1", "Bash", wait_for_go())]),
        tool_calls(&[("call_2", "UpdateGoal", json!({"status": "complete"}))]),
        text("Goal reached."),
        text("Nothing to fix."),
        text("Next answered."),
    ])
    .await;
    let set = ThreadGoalSetParams {
        thread_id: tui.ctx.thread.id.clone(),
        objective: Some("Ship it".to_string()),
        ..Default::default()
    };
    let requests = tui.ctx.client.request_handle();
    requests.request::<ThreadGoalSet>(set).await.unwrap();
    tui.driver.model_call(1).await;
    let queued = crate::queued::QueuedMessage {
        text: "/review [Pasted text #1]".to_string(),
        pastes: vec![("[Pasted text #1]".to_string(), "the wording".to_string())],
        ..Default::default()
    };
    tui.ctx.queued.push(queued);
    let next = crate::queued::QueuedMessage {
        text: "next prompt".to_string(),
        ..Default::default()
    };
    tui.ctx.queued.push(next);
    tui.run(async |driver: Driver| {
        driver
            .wait_for_screen("/review runs once Koda is idle")
            .await;
        go(&driver);
        driver.wait_for_screen("Goal reached.").await;
        let review = driver.model_call(4).await;
        assert!(review.contains("the wording"), "{review}");
        driver.wait_for_screen("Next answered.").await;
        let next = driver.model_call(5).await;
        assert!(next.contains("next prompt"), "{next}");
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}
