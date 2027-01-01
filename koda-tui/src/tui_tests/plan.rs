//! Plan mode: a proposed plan, and what the menu after it does.

use crossterm::event::KeyCode;
use koda_test_utils::network::ResponseTemplate;
use koda_test_utils::openai::text;

use super::start_turn;
use crate::test_tui::{BUSY_PROMPT, Driver, TestTui, input_box};

/// A reply that proposes a plan, as Plan's instructions ask.
fn proposed_plan() -> ResponseTemplate {
    text("Here is the plan.\n\n<proposed_plan>\n# Greeting\n- Add a hello line\n</proposed_plan>\n")
}

/// `/plan <prompt>` enters Plan and sends the prompt, whose turn tells the
/// model it plans; a proposed plan is drawn framed, and "Implement this
/// plan?" switches to Auto and sends "Implement the plan.", as Codex's TUI
/// does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn plan_then_implement_it() {
    use koda_state::thread_store::ThreadStore;
    let tui = TestTui::start(vec![proposed_plan(), text("All done.")]).await;
    let driver = tui
        .run(async |driver: Driver| {
            driver.wait_for_screen("AUTO").await;
            driver.submit("/plan add a greeting").await;
            driver.wait_for_screen("Implement this plan?").await;
            let screen = driver.screen();
            assert!(screen.contains("PLAN"), "{screen}");
            assert!(screen.contains("Proposed plan"), "{screen}");
            assert!(!screen.contains("<proposed_plan>"), "{screen}");
            assert!(screen.contains("No, keep planning"), "{screen}");
            let planning = driver.model_call(1).await;
            assert!(planning.contains("add a greeting"), "{planning}");
            assert!(planning.contains("plan mode"), "{planning}");
            assert!(planning.contains("<proposed_plan>"), "{planning}");

            // The first choice: implement it, in Auto.
            driver.press(KeyCode::Enter);
            driver.wait_for_screen("All done.").await;
            let implementing = driver.model_call(2).await;
            assert!(
                implementing.contains("Implement the plan."),
                "{implementing}"
            );
            // Plan's note stays where it was said, so the request still
            // starts as the last one did; that Plan ended comes after it.
            let told = implementing.rfind("Read-only thread").expect("Plan's note");
            let ended = implementing
                .rfind("## Plan mode ended")
                .expect("that it ended");
            assert!(told < ended, "still told it plans: {implementing}");
            driver.wait_for_screen("AUTO").await;
            driver.wait_for_screen_without(BUSY_PROMPT).await;
            driver
        })
        .await;
    let thread = driver.threads().await.remove(0);
    let mode = driver.db().await.get_thread_mode(&thread).await.unwrap();
    assert_eq!(mode.as_deref(), Some("auto"));
}

/// Typing while "Implement this plan?" is up is a reply: the menu goes,
/// the text is sent, and the thread stays in Plan.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn typing_a_reply_keeps_planning() {
    let tui = TestTui::start(vec![proposed_plan(), text("All done.")]).await;
    tui.run(async |driver: Driver| {
        driver.wait_for_screen("AUTO").await;
        driver.submit("/plan add a greeting").await;
        driver.wait_for_screen("Implement this plan?").await;
        driver.type_keys("use French");
        driver
            .wait_for_screen_that(
                |screen| input_box(screen).ends_with("useFrench"),
                "show the reply in the input box",
            )
            .await;
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("All done.").await;
        let reply = driver.model_call(2).await;
        assert!(reply.contains("use French"), "{reply}");
        assert!(reply.contains("plan mode"), "{reply}");
        let screen = driver.screen();
        assert!(screen.contains("PLAN"), "{screen}");
        assert!(!screen.contains("Implement this plan?"), "{screen}");
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// A turn Koda starts by itself closes "Implement this plan?", which can't be
/// opened again: the TUI says how to leave Plan instead.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_turn_that_closes_the_plan_question_says_how_to_leave_plan() {
    let mut tui = TestTui::start(vec![text("All done.")]).await;
    tui.ctx.enter_plan("").await;
    tui.ctx.offer_to_implement_plan();
    start_turn(&tui.ctx, "by itself").await;

    tui.run(async |driver: Driver| {
        driver.wait_for_screen("All done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        let screen = driver.screen();
        assert!(!screen.contains("Implement this plan?"), "{screen}");
        assert!(
            screen.contains("closed the question about the plan"),
            "{screen}"
        );
        assert!(screen.contains("Shift+Tab leaves Plan mode."), "{screen}");
        assert!(!screen.contains("Open it again"), "{screen}");
        driver
    })
    .await;
}
