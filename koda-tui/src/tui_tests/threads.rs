//! Threads: new, renamed, resumed, deleted, and the commands that run in
//! a thread of their own (`/side`, `/review`) or report on one
//! (`/feedback`, `/init`).

use std::collections::VecDeque;
use std::sync::Mutex;

use crossterm::event::KeyCode;
use koda_test_utils::network::FakeLlmServer;
use koda_test_utils::openai::{text, tool_calls};
use serde_json::json;

use super::{asked_write, ctrl, esc, go, picker_lines, wait_for_go};
use crate::test_tui::{BUSY_PROMPT, Driver, TestTui, input_box};

/// `/new` starts a thread with none of the last one's history.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn new_starts_a_fresh_thread() {
    let tui = TestTui::start(vec![text("All done."), text("All done.")]).await;
    tui.run(async |driver: Driver| {
        driver
            .submit_and_finish("echo topic please", "All done.")
            .await;
        driver.submit("/new").await;
        driver.wait_for_screen("new thread").await;
        driver.submit_and_finish("a fresh start", "All done.").await;
        let sent = driver.model_call(2).await;
        assert!(sent.contains("a fresh start"), "{sent}");
        assert!(
            !sent.contains("echo topic please"),
            "history carried over: {sent}"
        );
        driver
    })
    .await;
}

/// `/rename` names the thread and `/status` shows the name, the model and
/// the mode.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn rename_and_status() {
    let tui = TestTui::start(vec![]).await;
    tui.run(async |driver: Driver| {
        driver.submit("/rename Parser work").await;
        driver.wait_for_screen("Renamed to \"Parser work\"").await;
        driver.submit("/status").await;
        driver.wait_for_screen("Instructions").await;
        let screen = driver.screen();
        assert!(screen.contains("Parser work"), "{screen}");
        assert!(screen.contains("stub-model"), "{screen}");
        assert!(screen.contains("auto"), "{screen}");
        driver
    })
    .await;
}

/// A thread with one finished turn, from `prompt`, in a TUI that then
/// quits; its id.
async fn one_turn(tui: TestTui, prompt: &str) -> (Driver, String) {
    let driver = tui
        .run(async |driver: Driver| {
            driver.submit_and_finish(prompt, "All done.").await;
            driver
        })
        .await;
    let earlier = driver.threads().await;
    let id = earlier[0].clone();
    (driver, id)
}

/// `/resume <id>` resumes by id; `/resume delete <id>` removes a
/// thread, and the picker no longer offers it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn threads_resume_and_delete_by_id() {
    let tui = TestTui::start(vec![text("All done."); 3]).await;
    let (driver, bravo) = one_turn(tui, "bravo thread words").await;
    let (driver, charlie) = one_turn(
        TestTui::start_again(driver, None).await,
        "charlie thread words",
    )
    .await;
    assert_ne!(bravo, charlie);

    let tui = TestTui::start_again(driver, None).await;
    tui.run(async |driver: Driver| {
        driver.submit(&format!("/resume {bravo}")).await;
        driver.wait_for_screen("bravo thread words").await;
        // Its earlier turn is drawn as it was live (6h-b3).
        driver.wait_for_screen("thread resumed").await;
        let screen = driver.screen();
        assert!(screen.contains("Worked for"), "{screen}");
        driver.submit_and_finish("bravo again", "All done.").await;
        let sent = driver.model_call(3).await;
        assert!(sent.contains("bravo thread words"), "{sent}");
        assert!(!sent.contains("charlie thread words"), "{sent}");

        driver.submit(&format!("/resume delete {charlie}")).await;
        driver
            .wait_for_screen(&format!("Deleted thread {}", &charlie[..8]))
            .await;
        driver.submit("/resume").await;
        driver.wait_for_screen("Threads").await;
        let listed = picker_lines(&driver.screen(), "Threads");
        assert!(
            !listed.contains(&charlie[..8]),
            "deleted thread listed:\n{listed}"
        );
        assert!(listed.contains(&bravo[..8]), "{listed}");
        driver.key(esc());
        driver.wait_for_screen_without("Threads").await;
        driver
    })
    .await;
}

/// `/resume` with a name that is no thread's id says no thread matches it,
/// rather than doing nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn resume_with_a_name_that_matches_nothing_says_so() {
    let tui = TestTui::start(vec![]).await;
    tui.run(async |driver: Driver| {
        driver.submit("/resume nosuchname").await;
        driver
            .wait_for_screen("No thread found matching 'nosuchname'")
            .await;
        driver
    })
    .await;
}

/// A thread named `budget` in a project that has one, and a new thread
/// after it, which is the one a test resumes from.
async fn budget_thread_then_a_new_one(tui: TestTui) -> Driver {
    let driver = tui
        .run(async |driver: Driver| {
            driver.submit_and_finish("budget words", "All done.").await;
            driver.submit("/rename budget").await;
            driver.wait_for_screen("Renamed to \"budget\"").await;
            driver
        })
        .await;
    let tui = TestTui::start_again(driver, None).await;
    tui.run(async |driver: Driver| {
        driver.submit("/new").await;
        driver.wait_for_screen("new thread").await;
        driver
    })
    .await
}

/// `/resume <name>` opens the one thread with that name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn resume_by_a_name_opens_the_thread_with_it() {
    let tui = TestTui::start(vec![text("All done."); 2]).await;
    let driver = budget_thread_then_a_new_one(tui).await;
    let tui = TestTui::start_again(driver, None).await;
    tui.run(async |driver: Driver| {
        driver.submit("/resume budget").await;
        driver.wait_for_screen("Resumed thread").await;
        driver.wait_for_screen("budget words").await;
        driver
    })
    .await;
}

/// `/resume <name>` says so, rather than picking one, when two threads
/// have that name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn resume_by_a_name_two_threads_share_says_so() {
    let tui = TestTui::start(vec![text("All done."); 2]).await;
    let driver = budget_thread_then_a_new_one(tui).await;
    let tui = TestTui::start_again(driver, None).await;
    tui.run(async |driver: Driver| {
        driver.submit("/rename budget").await;
        driver.wait_for_screen("Renamed to \"budget\"").await;
        driver.submit("/resume budget").await;
        driver.wait_for_screen("2 threads are named 'budget'").await;
        driver
    })
    .await;
}

/// A thread `/resume` chose is open on the host before any prompt, so a
/// command about it answers: `/rewind 1` takes its last turn out, and
/// `/goal` reads its goal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_resumed_thread_takes_commands_before_a_prompt() {
    let tui = TestTui::start(vec![text("All done."); 2]).await;
    let (driver, bravo) = one_turn(tui, "bravo thread words").await;

    let tui = TestTui::start_again(driver, None).await;
    tui.run(async |driver: Driver| {
        driver.submit(&format!("/resume {bravo}")).await;
        driver.wait_for_screen("thread resumed").await;
        driver.submit("/goal").await;
        driver.wait_for_screen("No goal").await;
        driver.submit("/rewind 1").await;
        driver.wait_for_screen("Took the last turn out").await;
        // Its prompt is back in the input box, and gone from the history.
        driver.press(KeyCode::Enter);
        let sent = driver.model_call(2).await;
        assert_eq!(sent.matches("bravo thread words").count(), 1, "{sent}");
        driver
    })
    .await;
}

/// `/rewind` alone lists your prompts, newest first; Enter on one takes its
/// turn and the later ones out and puts it back in the input box, as
/// Claude Code's rewind menu does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn rewind_lists_your_prompts_to_pick_from() {
    let mut tui = TestTui::start(vec![
        text("One."),
        text("Two."),
        text("Three."),
        text("Again."),
    ])
    .await;
    // However slow the machine, the second Enter below is a double press.
    tui.ctx.refill_window = std::time::Duration::from_secs(3600);
    tui.run(async |driver: Driver| {
        driver.submit_and_finish("first prompt", "One.").await;
        driver.submit_and_finish("second prompt", "Two.").await;
        driver.submit_and_finish("third prompt", "Three.").await;
        driver.submit("/rewind").await;
        driver
            .wait_for_screen("Rewind the conversation to before")
            .await;
        let listed = picker_lines(&driver.screen(), "Rewind the conversation to before");
        let at = |prompt: &str| listed.find(prompt).unwrap_or_else(|| panic!("{listed}"));
        assert!(at("third prompt") < at("second prompt"), "{listed}");
        assert!(at("second prompt") < at("first prompt"), "{listed}");
        assert!(listed.contains("and the 1 after it"), "{listed}");
        // Typing closes the list, so Enter sends what was typed rather than
        // rewind with no prompt to put back.
        driver.type_keys("x");
        driver
            .wait_for_screen_without("Rewind the conversation to before")
            .await;
        driver
            .wait_for_screen_that(
                |screen| crate::test_tui::input_box(screen).ends_with('x'),
                "show the key typed in the input box",
            )
            .await;
        // So does Ctrl+Y, which puts back what Ctrl+U cut.
        driver.key(crossterm::event::KeyEvent::new(
            KeyCode::Char('u'),
            crossterm::event::KeyModifiers::CONTROL,
        ));
        driver.submit("/rewind").await;
        driver
            .wait_for_screen("Rewind the conversation to before")
            .await;
        driver.key(crossterm::event::KeyEvent::new(
            KeyCode::Char('y'),
            crossterm::event::KeyModifiers::CONTROL,
        ));
        driver
            .wait_for_screen_without("Rewind the conversation to before")
            .await;
        driver
            .wait_for_screen_that(
                |screen| crate::test_tui::input_box(screen).ends_with('x'),
                "show what Ctrl+Y put back",
            )
            .await;
        driver.key(esc());
        driver.submit("/rewind").await;
        driver
            .wait_for_screen("Rewind the conversation to before")
            .await;

        // Claude Code's keys for a list move in it: to the oldest, back to
        // the newest, down two and up one.
        driver.press(KeyCode::End);
        driver.press(KeyCode::Home);
        driver.key(ctrl('n'));
        driver.key(ctrl('n'));
        driver.key(ctrl('p'));
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("Took the last 2 turns out").await;
        driver
            .wait_for_screen_that(
                |screen| crate::test_tui::input_box(screen).contains("secondprompt"),
                "show the prompt picked back in the input box",
            )
            .await;
        // The Enter that picked it, pressed twice, doesn't send it.
        driver.press(KeyCode::Enter);
        driver.type_keys("!");
        driver.press(KeyCode::Enter);
        let sent = driver.model_call(4).await;
        assert!(sent.contains("first prompt"), "{sent}");
        assert_eq!(sent.matches("second prompt!").count(), 1, "{sent}");
        assert!(!sent.contains("third prompt"), "{sent}");
        assert!(!sent.contains("Two."), "{sent}");
        driver
    })
    .await;
}

/// The list closes when a turn starts, as Koda starts one on a goal: the
/// prompts it lists are the thread's from before, and a pick would take out
/// more than it said.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_turn_starting_closes_the_rewind_list() {
    use koda_client::protocol::methods::TurnStart;
    use koda_client::protocol::turn::{TurnStartParams, UserInput};
    let tui = TestTui::start(vec![text("One."), text("Two.")]).await;
    let requests = tui.ctx.client.request_handle();
    let thread_id = tui.ctx.thread.id.clone();
    tui.run(async |driver: Driver| {
        driver.submit_and_finish("first prompt", "One.").await;
        driver.submit("/rewind").await;
        driver
            .wait_for_screen("Rewind the conversation to before")
            .await;
        requests
            .request::<TurnStart>(TurnStartParams {
                thread_id,
                input: vec![UserInput::text("goal work")],
                client_user_message_id: None,
                mode: None,
                output_schema: None,
            })
            .await
            .unwrap();
        driver.wait_for_screen("Two.").await;
        driver
            .wait_for_screen_without("Rewind the conversation to before")
            .await;
        driver
    })
    .await;
}

/// A paste with the list open is a new prompt: Enter sends it, and nothing
/// is rewound.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_paste_with_the_rewind_list_open_is_sent() {
    let tui = TestTui::start(vec![text("One."), text("Two.")]).await;
    tui.run(async |driver: Driver| {
        driver.submit_and_finish("first prompt", "One.").await;
        driver.submit("/rewind").await;
        driver
            .wait_for_screen("Rewind the conversation to before")
            .await;
        // The paste alone closes the list, before any key.
        driver.paste("a new question");
        driver
            .wait_for_screen_without("Rewind the conversation to before")
            .await;
        driver.press(KeyCode::Enter);
        let sent = driver.model_call(2).await;
        assert!(sent.contains("first prompt"), "{sent}");
        assert!(sent.contains("a new question"), "{sent}");
        assert!(sent.contains("One."), "{sent}");
        driver.wait_for_screen("Two.").await;
        driver
    })
    .await;
}

/// The list closes when another client rewinds the thread: the prompts it
/// lists may be gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_rewind_elsewhere_closes_the_rewind_list() {
    use koda_client::protocol::methods::{ThreadRevert, ThreadTurnsList};
    use koda_client::protocol::thread::{ThreadRevertParams, ThreadTurnsListParams};
    let tui = TestTui::start(vec![text("One."), text("Two.")]).await;
    let requests = tui.ctx.client.request_handle();
    let thread_id = tui.ctx.thread.id.clone();
    tui.run(async |driver: Driver| {
        driver.submit_and_finish("first prompt", "One.").await;
        driver.submit_and_finish("second prompt", "Two.").await;
        driver.submit("/rewind").await;
        driver
            .wait_for_screen("Rewind the conversation to before")
            .await;
        let turns = requests
            .request::<ThreadTurnsList>(ThreadTurnsListParams {
                thread_id: thread_id.clone(),
                cursor: None,
                limit: None,
                sort_direction: None,
            })
            .await
            .unwrap();
        requests
            .request::<ThreadRevert>(ThreadRevertParams {
                thread_id,
                before_turn_id: turns.data[0].id.clone(),
            })
            .await
            .unwrap();
        driver
            .wait_for_screen_without("Rewind the conversation to before")
            .await;
        driver
    })
    .await;
}

/// An Esc before a turn Koda started by itself doesn't count toward Esc
/// twice after it; nor does Esc twice open the list while a wizard waits on
/// the input box, where the prompt picked would go.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn esc_twice_needs_both_presses_at_the_prompt() {
    let mut tui = TestTui::start(vec![text("One.")]).await;
    tui.ctx.rewind_window = std::time::Duration::from_secs(3600);
    // An Esc on the empty prompt, then a turn Koda starts by itself, which
    // the TUI follows as it begins.
    tui.ctx.rewind_armed_at = Some(std::time::Instant::now());
    super::start_turn(&tui.ctx, "first prompt").await;
    tui.run(async |driver: Driver| {
        driver.wait_for_screen("One.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        // Were the first Esc still armed, this one would open the list and
        // Enter would rewind before `/rename` ran.
        driver.key(esc());
        driver.press(KeyCode::Enter);
        driver.submit("/rename after").await;
        driver.wait_for_screen("Renamed to \"after\"").await;
        let screen = driver.screen();
        assert!(!screen.contains("Took the last"), "{screen}");

        // A wizard waits on the input box; the shortcuts overlay hides its
        // trail, and Esc no longer cancels it.
        driver.submit("/key").await;
        driver.wait_for_screen("API key").await;
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("Paste or type it").await;
        driver.press(KeyCode::Char('?'));
        driver.wait_for_screen("Shortcuts").await;
        driver.press(KeyCode::Right);
        driver.wait_for_screen_without("Shortcuts").await;
        driver.key(esc());
        driver.key(esc());
        // Enter answers the wizard, not a list.
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("No API key provided").await;
        let screen = driver.screen();
        assert!(!screen.contains("Took the last"), "{screen}");
        driver
    })
    .await;
}

/// A `/rewind` queued behind a turn, run with a draft in the input box,
/// opens no list: the prompt picked would go back into the box.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn rewind_with_a_draft_in_the_box_asks_to_clear_it() {
    let mut tui = TestTui::start(vec![]).await;
    tui.ctx.textarea.insert_str("a draft");
    tui.ctx.pending_command = Some("/rewind".to_string());
    tui.run(async |driver: Driver| {
        driver.wait_for_screen("Clear the input box first").await;
        let screen = driver.screen();
        assert!(
            !screen.contains("Rewind the conversation to before"),
            "{screen}"
        );
        assert!(
            crate::test_tui::input_box(&screen).ends_with("adraft"),
            "{screen}"
        );
        // Cleared, so Ctrl+D quits.
        driver.key(esc());
        driver
    })
    .await;
}

/// A click between two presses of Esc makes them two, not Esc twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_click_disarms_esc_twice() {
    let mut tui = TestTui::start(vec![text("One.")]).await;
    tui.ctx.rewind_window = std::time::Duration::from_secs(3600);
    tui.run(async |driver: Driver| {
        driver.submit_and_finish("first prompt", "One.").await;
        driver.key(esc());
        driver.click();
        driver.key(esc());
        // Were the list open, this would rewind.
        driver.press(KeyCode::Enter);
        driver.submit("/rename after").await;
        driver.wait_for_screen("Renamed to \"after\"").await;
        let screen = driver.screen();
        assert!(!screen.contains("Took the last"), "{screen}");
        driver
    })
    .await;
}

/// Esc twice on an empty prompt opens the list, as in Claude Code; the Esc
/// that clears what was typed isn't the first of the two.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn esc_twice_on_an_empty_prompt_lists_your_prompts() {
    let mut tui = TestTui::start(vec![text("One.")]).await;
    // A slow runner mustn't split the two presses past the window.
    tui.ctx.rewind_window = std::time::Duration::from_secs(3600);
    tui.run(async |driver: Driver| {
        driver.submit_and_finish("first prompt", "One.").await;
        driver.type_keys("draft");
        driver
            .wait_for_screen_that(
                |screen| crate::test_tui::input_box(screen).ends_with("draft"),
                "show the draft",
            )
            .await;
        // Clears the draft; then the two that open the list. Were the
        // second to open it, the third would close it again, and Enter on
        // the empty prompt would do nothing.
        driver.key(esc());
        driver.key(esc());
        driver.key(esc());
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("Took the last turn out").await;
        driver
            .wait_for_screen_that(
                |screen| crate::test_tui::input_box(screen).contains("firstprompt"),
                "show the prompt back in the input box",
            )
            .await;
        // Cleared, so Ctrl+D quits.
        driver.key(esc());
        driver
    })
    .await;
}

/// `/resume` opens the thread chosen after another client archived the one
/// the TUI was in, too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_resumed_thread_takes_commands_after_an_archive() {
    use koda_client::protocol::{methods::ThreadArchive, thread::ThreadArchiveParams};
    let tui = TestTui::start(vec![text("All done."); 2]).await;
    let (driver, bravo) = one_turn(tui, "bravo thread words").await;
    let tui = TestTui::start_again(driver, None).await;
    let archived = tui
        .ctx
        .client
        .request::<ThreadArchive>(ThreadArchiveParams {
            thread_id: tui.ctx.thread.id.clone(),
            discard_worktree_changes: None,
        });
    archived.await.unwrap();
    tui.run(async |driver: Driver| {
        driver.wait_for_screen("This thread was archived").await;
        driver.submit(&format!("/resume {bravo}")).await;
        driver.wait_for_screen("thread resumed").await;
        driver.submit("/goal").await;
        driver.wait_for_screen("No goal").await;
        driver
    })
    .await;
}

/// The picker takes on the mode a thread was left in, as `/resume <id>`
/// does: a Plan thread stays in Plan, where its goal starts no turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_plan_thread_picked_stays_in_plan() {
    use koda_state::db::goals::GoalStatus;
    use koda_state::thread_store::ThreadStore;
    let tui = TestTui::start(vec![text("All done."); 3]).await;
    let (driver, bravo) = one_turn(tui, "bravo thread words").await;
    let db = driver.db().await;
    db.set_thread_mode(&bravo, "plan").await.unwrap();
    db.replace_goal(&bravo, "Ship it", GoalStatus::Active, None)
        .await
        .unwrap();
    let tui = TestTui::start_again(driver, None).await;
    tui.run(async |driver: Driver| {
        driver.submit("/resume").await;
        driver.wait_for_screen("Threads").await;
        driver.press(KeyCode::Down);
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("thread resumed").await;
        // The host has answered a command in the thread by then, after which
        // a goal it may work on starts a turn.
        driver.submit("/goal").await;
        driver.wait_for_screen("Ship it").await;
        driver.submit_and_finish("carry on", "All done.").await;
        let sent = driver.model_call(2).await;
        assert!(sent.contains("carry on"), "{sent}");
        assert!(!sent.contains("Continue working toward"), "{sent}");
        driver
    })
    .await;
    let mode = db.get_thread_mode(&bravo).await.unwrap();
    assert_eq!(mode.as_deref(), Some("plan"));
}

/// What is pasted after `/goal` is the goal, short or as a marker, though the
/// list of commands was open. One that is too long is refused, and the goal the
/// thread has stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_pasted_goal_is_set_whole_or_leaves_the_one_there_is() {
    use koda_state::db::goals::MAX_GOAL_OBJECTIVE_CHARS;
    use koda_state::thread_store::ThreadStore;
    let wait = tool_calls(&[("call_1", "Bash", wait_for_go())]);
    let replies = vec![text("All done."), wait, text("All done.")];
    let tui = TestTui::start(replies).await;
    let (driver, id) = one_turn(tui, "bravo thread words").await;
    let db = driver.db().await;
    // In Plan a goal starts no turn.
    db.set_thread_mode(&id, "plan").await.unwrap();
    let resume = Some(crate::thread_id::Resume::Id(id.clone()));
    let tui = TestTui::start_again(driver, resume).await;
    tui.run(async |driver: Driver| {
        let objective = async || {
            let goal = db.get_goal(&id).await.unwrap();
            goal.map(|goal| goal.objective).unwrap_or_default()
        };
        let long = "keep the docs current ".repeat(60);
        for (pasted, said) in [("Ship it", "Goal set: Ship it"), (&*long, "Goal set: <ref")] {
            driver.type_keys("/goal ");
            driver.paste(pasted);
            driver.press(KeyCode::Enter);
            driver.wait_for_screen(said).await;
            let set = objective().await;
            assert!(set.contains(pasted.trim()), "{set}");
        }
        let too_long = "x".repeat(MAX_GOAL_OBJECTIVE_CHARS + 1);
        driver.type_keys("/goal ");
        driver.paste(&too_long);
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("objective is at most").await;
        assert!(objective().await.contains(long.trim()));

        // While a turn runs, too.
        driver.submit("wait for it").await;
        driver.wait_for_screen(BUSY_PROMPT).await;
        for (pasted, said) in [(&*too_long, "objective is at most"), ("Sail it", "Sail it")] {
            driver.type_keys("/goal ");
            driver.paste(pasted);
            driver.press(KeyCode::Enter);
            driver
                .wait_for_screen_that(
                    |screen| !input_box(screen).contains("/goal") && screen.contains(said),
                    "take the goal",
                )
                .await;
            let kept = pasted == too_long;
            let want = if kept { long.trim() } else { "Sail it" };
            assert!(objective().await.contains(want), "{said}");
        }
        go(&driver);
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// A thread resumed with its goal active goes on with it at once, as Codex
/// goes on with a thread's goal at `thread/resume`: by id at start-up and
/// from the picker, before anything else is typed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_resumed_thread_goes_on_with_its_goal_at_once() {
    use koda_state::db::goals::GoalStatus;
    for at_start in [true, false] {
        let tui = TestTui::start(vec![
            text("All done."),
            tool_calls(&[("call_1", "UpdateGoal", json!({"status": "complete"}))]),
            text("The goal is complete."),
        ])
        .await;
        let (driver, bravo) = one_turn(tui, "bravo thread words").await;
        driver
            .db()
            .await
            .replace_goal(&bravo, "Ship it", GoalStatus::Active, None)
            .await
            .unwrap();
        let resume = at_start.then(|| crate::thread_id::Resume::Id(bravo.clone()));
        let tui = TestTui::start_again(driver, resume).await;
        tui.run(async |driver: Driver| {
            if !at_start {
                driver.submit("/resume").await;
                driver.wait_for_screen("Threads").await;
                driver.press(KeyCode::Down);
                driver.press(KeyCode::Enter);
            }
            let sent = driver.model_call(2).await;
            assert!(
                sent.contains("Continue working toward"),
                "{at_start}: {sent}"
            );
            driver.wait_for_screen("The goal is complete.").await;
            driver
        })
        .await;
    }
}

/// A resumed thread goes on in its own mode, as in Codex, not the TUI's: by
/// id and from the picker.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_resumed_thread_goes_on_in_its_own_mode() {
    for by_id in [true, false] {
        let tui = TestTui::start(vec![text("All done."); 2]).await;
        let (driver, bravo) = one_turn(tui, "bravo thread words").await;
        let tui = TestTui::start_again(driver, None).await;
        tui.run(async |driver: Driver| {
            driver.submit("/plan").await;
            driver.wait_for_screen("PLAN").await;
            if by_id {
                driver.submit(&format!("/resume {bravo}")).await;
            } else {
                driver.submit("/resume").await;
                driver.wait_for_screen("Threads").await;
                driver.press(KeyCode::Down);
                driver.press(KeyCode::Enter);
            }
            driver.wait_for_screen("AUTO").await;
            driver.submit_and_finish("carry on", "All done.").await;
            let sent = driver.model_call(2).await;
            assert!(sent.contains("bravo thread words"), "{sent}");
            assert!(!sent.contains("Read-only thread"), "{sent}");
            driver
        })
        .await;
    }
}

/// A side conversation goes back to the main thread, not to another:
/// the commands that switch threads are refused there, as in Codex, and so
/// is `/rewind`, by Esc twice too, as Codex refuses its backtrack there. Going
/// back deletes the side's own fork and no other thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_side_conversation_goes_to_no_other_thread() {
    let tui = TestTui::start(vec![text("All done."); 3]).await;
    let (driver, bravo) = one_turn(tui, "bravo thread words").await;
    let mut tui = TestTui::start_again(driver, None).await;
    tui.ctx.rewind_window = std::time::Duration::from_secs(3600);
    let driver = tui
        .run(async |driver: Driver| {
            driver.submit_and_finish("main words", "All done.").await;
            driver.submit("/side").await;
            driver.wait_for_screen("Ask a side question").await;
            let resume = format!("/resume {bravo}");
            for command in [
                &*resume,
                "/new",
                "/clear",
                "/fork",
                "/provider ollama",
                "/rewind 1",
            ] {
                driver.submit(command).await;
                let name = command.split(' ').next().unwrap();
                driver
                    .wait_for_screen(&format!("{name} is unavailable in side"))
                    .await;
            }
            driver.key(esc());
            driver.key(esc());
            driver
                .wait_for_screen_that(
                    |screen| screen.matches("/rewind is unavailable in side").count() == 2,
                    "refuse Esc twice too",
                )
                .await;
            driver.key(ctrl('c'));
            driver.wait_for_screen("Back in the main thread").await;
            driver
        })
        .await;
    let left = driver.threads().await;
    assert!(left.contains(&bravo), "{left:?}");
    assert_eq!(left.len(), 2, "{left:?}");
}

/// A thread that can't be opened, one another Koda process writes, leaves
/// the TUI in the one it was in, as in Codex: still open on the host, with
/// its background command running, and the next prompt goes to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_refused_resume_stays_in_the_thread() {
    let tui = TestTui::start(vec![
        text("All done."),
        tool_calls(&[(
            "call_1",
            "Bash",
            json!({"command": "sleep 41", "background": true}),
        )]),
        text("All done."),
        text("All done."),
    ])
    .await;
    let (driver, bravo) = one_turn(tui, "bravo thread words").await;
    let held = driver.db().await.acquire_writer(&bravo).await.unwrap();
    let tui = TestTui::start_again(driver, None).await;
    tui.run(async |driver: Driver| {
        driver.submit_and_finish("main words", "All done.").await;
        driver.submit(&format!("/resume {bravo}")).await;
        driver.wait_for_screen("still in this one").await;
        driver.submit_and_finish("carry on", "All done.").await;
        let sent = driver.model_call(4).await;
        assert!(sent.contains("main words"), "{sent}");
        assert!(!sent.contains("bravo thread words"), "{sent}");
        driver.submit("/stop").await;
        driver.wait_for_screen("Stopped 1 background task.").await;
        driver
    })
    .await;
    drop(held);
}

/// The thread picked from the list after `/new` opens at once, the one the
/// TUI was in when it was archived too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn an_archived_thread_picked_after_new_opens_at_once() {
    let tui = TestTui::start(vec![text("All done."); 2]).await;
    let (driver, bravo) = one_turn(tui, "bravo thread words").await;
    let mut tui = TestTui::start_again(driver, None).await;
    // As the TUI stands after `/new` from a thread archived meanwhile.
    tui.ctx.archived_in = bravo;
    tui.run(async |driver: Driver| {
        driver.submit("/resume").await;
        driver.wait_for_screen("Threads").await;
        driver.press(KeyCode::Down);
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("thread resumed").await;
        driver.submit("/goal").await;
        driver.wait_for_screen("No goal").await;
        driver
    })
    .await;
}

/// Quitting deletes the side conversation's own fork, whatever thread the
/// TUI has come to, and nothing from a sub-agent's thread, which is the
/// agent's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn quitting_deletes_the_sides_fork_and_no_other_thread() {
    use super::sub_agents::stored;
    let tui = TestTui::start(vec![text("All done."); 2]).await;
    let (driver, bravo) = one_turn(tui, "bravo thread words").await;
    let mut tui =
        TestTui::start_again(driver, Some(crate::thread_id::Resume::Id(bravo.clone()))).await;
    let main = tui.ctx.thread.id.clone();
    assert_eq!(main, bravo);
    tui.ctx.enter_side("which colour was it", None).await;
    let fork = tui.ctx.thread.id.clone();
    // Another provider would start a thread of its own: refused.
    let elsewhere = Some("http://127.0.0.1:1/v1".to_string());
    tui.ctx.switch_provider(None, elsewhere, None).await;
    assert_eq!(tui.ctx.thread.id, fork);
    assert!(stored(&tui.ctx, &fork).await, "no fork to delete");
    tui.ctx.thread.id = main.clone();
    tui.ctx.close_side().await;
    assert!(!stored(&tui.ctx, &fork).await, "the fork was kept");
    assert!(stored(&tui.ctx, &main).await, "another thread was deleted");

    let mut agent = crate::tui_context::side::SideState::new(
        tui.ctx.thread.clone(),
        tui.ctx.settings.clone(),
        None,
    );
    agent.agent = Some("task".into());
    tui.ctx.side = Some(agent);
    tui.ctx.close_side().await;
    assert!(
        stored(&tui.ctx, &main).await,
        "the agent's thread was deleted"
    );
}

/// Back to a thread that was archived, once it is unarchived: `/resume`
/// opens it again, though the TUI gave up on it before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_thread_given_up_on_opens_again() {
    use koda_client::protocol::methods::{ThreadArchive, ThreadUnarchive};
    use koda_client::protocol::thread::{ThreadArchiveParams, ThreadUnarchiveParams};
    let tui = TestTui::start(vec![text("All done."); 2]).await;
    let (driver, bravo) = one_turn(tui, "bravo thread words").await;
    let mut tui =
        TestTui::start_again(driver, Some(crate::thread_id::Resume::Id(bravo.clone()))).await;
    let requests = tui.ctx.client.request_handle();
    requests
        .request::<ThreadArchive>(ThreadArchiveParams {
            thread_id: bravo.clone(),
            discard_worktree_changes: None,
        })
        .await
        .unwrap();
    super::read_until(&mut tui.ctx, |message| {
        matches!(
            message,
            koda_client::ServerEvent::Notification(
                koda_client::protocol::ServerNotification::ThreadArchived(_)
            )
        )
    })
    .await;
    tui.ctx.host_thread.clear();
    tui.ctx.archived_in = bravo.clone();
    tui.run(async |driver: Driver| {
        requests
            .request::<ThreadUnarchive>(ThreadUnarchiveParams {
                thread_id: bravo.clone(),
            })
            .await
            .unwrap();
        driver.submit(&format!("/resume {bravo}")).await;
        driver.wait_for_screen("Already in this thread").await;
        driver.submit("/goal").await;
        driver.wait_for_screen("No goal").await;
        driver
    })
    .await;
}

/// A mode chosen while the thread was archived, which the host never heard,
/// is the one it opens in again, with `/resume` or the next prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_mode_chosen_while_archived_holds_once_it_opens_again() {
    use koda_client::protocol::methods::{ThreadArchive, ThreadUnarchive};
    use koda_client::protocol::thread::{ThreadArchiveParams, ThreadUnarchiveParams};
    for resumed in [true, false] {
        let tui = TestTui::start(vec![text("All done."); 2]).await;
        let (driver, bravo) = one_turn(tui, "bravo thread words").await;
        let again = Some(crate::thread_id::Resume::Id(bravo.clone()));
        let tui = TestTui::start_again(driver, again).await;
        let requests = tui.ctx.client.request_handle();
        tui.run(async |driver: Driver| {
            let archive = ThreadArchiveParams {
                thread_id: bravo.clone(),
                discard_worktree_changes: None,
            };
            requests.request::<ThreadArchive>(archive).await.unwrap();
            driver.wait_for_screen("This thread was archived").await;
            driver.key(crossterm::event::KeyEvent::new(
                KeyCode::BackTab,
                crossterm::event::KeyModifiers::SHIFT,
            ));
            driver.wait_for_screen("PLAN").await;
            let unarchive = ThreadUnarchiveParams {
                thread_id: bravo.clone(),
            };
            requests
                .request::<ThreadUnarchive>(unarchive)
                .await
                .unwrap();
            if resumed {
                driver.submit(&format!("/resume {bravo}")).await;
                driver.wait_for_screen("Already in this thread").await;
            }
            driver.submit_and_finish("carry on", "All done.").await;
            let sent = driver.model_call(2).await;
            assert!(sent.contains("Read-only thread"), "{resumed}: {sent}");
            assert!(driver.screen().contains("PLAN"), "{}", driver.screen());
            driver
        })
        .await;
    }
}

/// A resume that fails leaves the launch flags' mode where it was: the mode
/// chosen while the TUI's own thread was archived still holds when that
/// thread opens again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_failed_resume_keeps_the_mode_chosen_while_archived() {
    use koda_client::protocol::methods::{ThreadArchive, ThreadUnarchive};
    use koda_client::protocol::state::TrustMode;
    use koda_client::protocol::thread::{ThreadArchiveParams, ThreadUnarchiveParams};
    let tui = TestTui::start(vec![text("All done."); 3]).await;
    let (driver, alpha) = one_turn(tui, "alpha thread words").await;
    let (driver, bravo) = one_turn(
        TestTui::start_again(driver, None).await,
        "bravo thread words",
    )
    .await;
    let held = driver.db().await.acquire_writer(&alpha).await.unwrap();
    let again = Some(crate::thread_id::Resume::Id(bravo.clone()));
    let tui = TestTui::start_again_in(driver, again, TrustMode::Auto).await;
    let requests = tui.ctx.client.request_handle();
    tui.run(async |driver: Driver| {
        let archive = ThreadArchiveParams {
            thread_id: bravo.clone(),
            discard_worktree_changes: None,
        };
        requests.request::<ThreadArchive>(archive).await.unwrap();
        driver.wait_for_screen("This thread was archived").await;
        driver.key(crossterm::event::KeyEvent::new(
            KeyCode::BackTab,
            crossterm::event::KeyModifiers::SHIFT,
        ));
        driver.wait_for_screen("PLAN").await;
        driver.submit(&format!("/resume {alpha}")).await;
        driver.wait_for_screen("still in this one").await;
        let unarchive = ThreadUnarchiveParams {
            thread_id: bravo.clone(),
        };
        requests
            .request::<ThreadUnarchive>(unarchive)
            .await
            .unwrap();
        driver.submit_and_finish("carry on", "All done.").await;
        let sent = driver.model_call(3).await;
        assert!(sent.contains("Read-only thread"), "{sent}");
        assert!(driver.screen().contains("PLAN"), "{}", driver.screen());
        driver
    })
    .await;
    drop(held);
}

/// The mode `koda resume --mode` gives goes to the thread picked from the
/// list it opens, by way of the archived ones too, and to every thread
/// resumed later, as Codex applies its launch flags to each resume: from a
/// list after a pick that opened nothing or once Ctrl+R has replaced it, and
/// by id.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_flags_mode_holds_for_every_later_list() {
    use koda_client::protocol::state::TrustMode;
    use koda_state::thread_store::ThreadStore;
    let pick_bravo = async |driver: &Driver| {
        driver.press(KeyCode::Down);
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("thread resumed").await;
    };
    for first in ["enter", "ctrl+r", "tab", "by id"] {
        let tui = TestTui::start(vec![text("All done.")]).await;
        let (driver, bravo) = one_turn(tui, "bravo thread words").await;
        let db = driver.db().await;
        db.set_thread_mode(&bravo, "plan").await.unwrap();
        // As `koda resume --mode auto` starts.
        let mut tui = TestTui::start_again_in(driver, None, TrustMode::Auto).await;
        tui.ctx.mode_on_pick = Some(TrustMode::Auto);
        tui.run(async |driver: Driver| {
            driver.submit("/resume").await;
            driver.wait_for_screen("Threads").await;
            match first {
                "enter" => {
                    driver.press(KeyCode::Enter);
                    driver.wait_for_screen("Already in this thread").await;
                }
                "ctrl+r" => {
                    driver.key(ctrl('r'));
                    driver.wait_for_screen_without("Threads").await;
                    driver.key(esc());
                }
                "by id" => {
                    driver.press(KeyCode::Enter);
                    driver.wait_for_screen("Already in this thread").await;
                    driver.submit(&format!("/resume {bravo}")).await;
                    driver.wait_for_screen("thread resumed").await;
                    driver.wait_for_screen("AUTO").await;
                    return driver;
                }
                _ => {
                    driver.press(KeyCode::Tab);
                    driver.wait_for_screen("Archived").await;
                    driver.press(KeyCode::Tab);
                }
            }
            if first != "tab" {
                driver.submit("/resume").await;
            }
            driver.wait_for_screen("bravo thread words").await;
            pick_bravo(&driver).await;
            driver.wait_for_screen("AUTO").await;
            driver
        })
        .await;
        let mode = db.get_thread_mode(&bravo).await.unwrap();
        assert_eq!(mode.as_deref(), Some("auto"), "{first}");
    }
}

/// A thread picked with `koda resume --mode plan` that can't be opened yet,
/// as one the shared server still holds, opens in Plan when tried again, by
/// id or from the list.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_flags_mode_outlives_a_pick_that_was_refused() {
    for by_id in [true, false] {
        let tui = TestTui::start(vec![text("All done."); 2]).await;
        let (driver, bravo) = one_turn(tui, "bravo thread words").await;
        let held = driver.db().await.acquire_writer(&bravo).await.unwrap();
        let mut tui = TestTui::start_again(driver, None).await;
        tui.ctx.mode_on_pick = Some(koda_client::protocol::state::TrustMode::Plan);
        tui.run(async |driver: Driver| {
            let pick = async || {
                driver.submit("/resume").await;
                driver.wait_for_screen("Threads").await;
                driver.press(KeyCode::Down);
                driver.press(KeyCode::Enter);
            };
            pick().await;
            driver.wait_for_screen("still in this one").await;
            drop(held);
            if by_id {
                driver.submit(&format!("/resume {bravo}")).await;
            } else {
                pick().await;
            }
            driver.wait_for_screen("thread resumed").await;
            driver.wait_for_screen("PLAN").await;
            driver.submit_and_finish("look", "All done.").await;
            let sent = driver.model_call(2).await;
            assert!(sent.contains("Read-only thread"), "by id {by_id}: {sent}");
            driver
        })
        .await;
    }
}

/// Back from a side conversation, the main thread is in its own mode: a
/// switch made during its turn, which the host applied as the turn ended
/// while the TUI was away, holds, and one made in the side conversation stays
/// there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn back_from_a_side_conversation_the_main_thread_keeps_its_mode() {
    let shift_tab =
        || crossterm::event::KeyEvent::new(KeyCode::BackTab, crossterm::event::KeyModifiers::SHIFT);
    for during_turn in [true, false] {
        let server = FakeLlmServer::spawn().await;
        let main = Mutex::new(VecDeque::from([
            tool_calls(&[("call_1", "Bash", wait_for_go())]),
            text("Main done."),
            text("Next done."),
        ]));
        server
            .mount_fn("POST", r".*/chat/completions$", move |request| {
                let body = String::from_utf8_lossy(&request.body);
                if body.contains("You are in a side conversation") {
                    return text("Side answer.");
                }
                main.lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| text("(no more replies)"))
            })
            .await;
        let tui = TestTui::start_on(server).await;
        tui.run(async |driver: Driver| {
            driver.submit("first prompt").await;
            driver.model_call(1).await;
            driver.wait_for_screen(BUSY_PROMPT).await;
            if during_turn {
                // Applied once the turn ends, which it does in the side
                // conversation.
                driver.key(shift_tab());
                driver.wait_for_screen("PLAN").await;
            }
            driver
                .submit_and_finish("/side what now", "Side answer.")
                .await;
            go(&driver);
            driver
                .wait_for_screen("The main thread's turn has ended")
                .await;
            if !during_turn {
                driver.key(shift_tab());
                driver.wait_for_screen("PLAN").await;
            }
            driver.key(ctrl('c'));
            driver.wait_for_screen("Back in the main thread").await;
            let expected = if during_turn { "PLAN" } else { "AUTO" };
            driver.wait_for_screen(expected).await;
            driver.submit_and_finish("and next", "Next done.").await;
            let sent = driver.model_call(4).await;
            assert_eq!(
                sent.contains("Read-only thread"),
                during_turn,
                "during the turn {during_turn}: {sent}"
            );
            assert!(driver.screen().contains(expected), "{}", driver.screen());
            driver
        })
        .await;
    }
}

/// A mode chosen while the thread was archived goes to a copy made of it,
/// with `/fork` or `/side`, as it goes to the thread opened again. Back
/// from the side conversation, the main thread opens again in it with the
/// next prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_mode_chosen_while_archived_goes_to_a_copy() {
    use koda_client::protocol::methods::{ThreadArchive, ThreadUnarchive};
    use koda_client::protocol::thread::{ThreadArchiveParams, ThreadUnarchiveParams};
    for command in ["/fork", "/side what now"] {
        let tui = TestTui::start(vec![text("All done."); 3]).await;
        let (driver, bravo) = one_turn(tui, "bravo thread words").await;
        let again = Some(crate::thread_id::Resume::Id(bravo.clone()));
        let tui = TestTui::start_again(driver, again).await;
        let requests = tui.ctx.client.request_handle();
        tui.run(async |driver: Driver| {
            let archive = ThreadArchiveParams {
                thread_id: bravo.clone(),
                discard_worktree_changes: None,
            };
            requests.request::<ThreadArchive>(archive).await.unwrap();
            driver.wait_for_screen("This thread was archived").await;
            driver.key(crossterm::event::KeyEvent::new(
                KeyCode::BackTab,
                crossterm::event::KeyModifiers::SHIFT,
            ));
            driver.wait_for_screen("PLAN").await;
            let unarchive = ThreadUnarchiveParams {
                thread_id: bravo.clone(),
            };
            requests
                .request::<ThreadUnarchive>(unarchive)
                .await
                .unwrap();
            if command == "/fork" {
                driver.submit(command).await;
                driver.wait_for_screen("Forked into").await;
                driver.submit_and_finish("carry on", "All done.").await;
            } else {
                driver.submit_and_finish(command, "All done.").await;
            }
            let sent = driver.model_call(2).await;
            assert!(sent.contains("Read-only thread"), "{command}: {sent}");
            assert!(driver.screen().contains("PLAN"), "{}", driver.screen());
            if command != "/fork" {
                driver.key(ctrl('c'));
                driver.wait_for_screen("Back in the main thread").await;
                driver.submit_and_finish("and the main", "All done.").await;
                let sent = driver.model_call(3).await;
                assert!(sent.contains("bravo thread words"), "{sent}");
                assert!(sent.contains("Read-only thread"), "{sent}");
                // Nothing went to it while it was closed.
                let screen = driver.screen();
                assert!(!screen.contains("didn't reach Koda's host"), "{screen}");
            }
            driver
        })
        .await;
    }
}

/// Back from a side conversation or a sub-agent's thread, the main thread
/// is in a mode another window gave it meanwhile: the TUI doesn't send its
/// own back. The test hands the TUI the main thread's settings report
/// itself, as it arrives there, so the return can't come first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn back_from_another_thread_a_mode_set_elsewhere_holds() {
    use koda_client::protocol::ServerNotification;
    use koda_client::protocol::state::TrustMode;
    use koda_client::protocol::thread::ThreadSettingsUpdatedNotification;
    let mut tui = TestTui::start(vec![text("All done."), text("Side answer.")]).await;
    let main = tui.ctx.thread.id.clone();
    let switched = |tui: &TestTui, mode| {
        let mut settings = tui.ctx.side.as_ref().unwrap().main_settings.clone();
        settings.mode = mode;
        koda_client::ServerEvent::Notification(ServerNotification::ThreadSettingsUpdated(
            ThreadSettingsUpdatedNotification {
                thread_id: main.clone(),
                thread_settings: settings,
            },
        ))
    };
    super::start_turn(&tui.ctx, "pick a colour").await;
    super::read_until(&mut tui.ctx, |message| {
        matches!(
            message,
            koda_client::ServerEvent::Notification(ServerNotification::TurnCompleted(_))
        )
    })
    .await;
    tui.ctx.enter_side("", None).await;
    assert!(tui.ctx.side.is_some(), "no side conversation");
    assert_eq!(tui.ctx.mode, TrustMode::Auto);

    // Another window switched the main thread to Plan.
    let report = switched(&tui, TrustMode::Plan);
    assert!(tui.ctx.note_main_thread(&report));
    tui.ctx.leave_side().await;
    assert_eq!(tui.ctx.thread.id, main);
    assert_eq!(
        tui.ctx.mode,
        TrustMode::Plan,
        "the TUI's own mode went back"
    );

    // Back from a sub-agent's thread, for which any other stands in, it is
    // in Auto again.
    let agent = crate::child_activity::PanelTarget::Agent {
        name: "task".into(),
        thread: Some(main.clone()),
        id: None,
    };
    tui.ctx.enter_agent(agent, None).await;
    let report = switched(&tui, TrustMode::Auto);
    assert!(tui.ctx.note_main_thread(&report));
    tui.ctx.leave_side().await;
    assert_eq!(tui.ctx.mode, TrustMode::Auto, "the mode from before stayed");
}

/// Reconnected, the TUI shows the mode the thread runs in on the server: a
/// switch made while the connection was down never reached it, and is
/// dropped, as Codex's TUI drops it, saying so. The test TUI's host runs in its
/// process, with nothing to reconnect to, so the test hands the TUI the
/// server's answer to the resume a reconnect sends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn reconnected_the_tui_shows_the_mode_the_thread_runs_in() {
    use koda_client::protocol::methods::ThreadRead;
    use koda_client::protocol::state::TrustMode;
    use koda_client::protocol::thread::{ThreadReadParams, ThreadResumeResponse};
    let mut tui = TestTui::start(vec![text("All done.")]).await;
    // Shift+Tab while the connection was down: shown, never sent.
    tui.ctx.mode = TrustMode::Plan;
    // The thread as the server answers the resume, with what it runs
    // with as the host reported it on opening: Auto.
    let mut read = tui
        .ctx
        .client
        .request::<ThreadRead>(ThreadReadParams {
            thread_id: tui.ctx.thread.id.clone(),
            include_turns: true,
        })
        .await
        .unwrap();
    assert_eq!(tui.ctx.settings.mode, TrustMode::Auto);
    read.thread.settings = Some(Box::new(tui.ctx.settings.clone()));
    let started = ThreadResumeResponse {
        thread: read.thread,
    };
    assert_eq!(tui.ctx.resumed_after_reconnect(&started), None);
    assert_eq!(tui.ctx.mode, TrustMode::Auto);
    // Said, and the prompt that reconnected waits, as Codex keeps it.
    assert!(tui.ctx.mode_dropped, "the dropped switch went unsaid");
    assert_eq!(tui.ctx.confirmed_mode, TrustMode::Auto);
    // Another window's switch: the TUI's mode is the one last confirmed, the
    // server has another. Taken without a word.
    tui.ctx.mode_dropped = false;
    let mut elsewhere = started.clone();
    if let Some(settings) = elsewhere.thread.settings.as_mut() {
        settings.mode = TrustMode::Plan;
    }
    assert_eq!(tui.ctx.resumed_after_reconnect(&elsewhere), None);
    assert!(
        !tui.ctx.mode_dropped,
        "another window's switch was called dropped"
    );
    assert_eq!(tui.ctx.mode, TrustMode::Plan);
    assert_eq!(tui.ctx.confirmed_mode, TrustMode::Plan);
    // And back, as the host reports Auto again.
    assert_eq!(tui.ctx.resumed_after_reconnect(&started), None);
    assert!(!tui.ctx.mode_dropped);
    assert_eq!(tui.ctx.mode, TrustMode::Auto);
    tui.run(async |driver: Driver| {
        driver.wait_for_screen("AUTO").await;
        let screen = driver.screen();
        assert_eq!(
            screen.matches("didn't confirm the mode").count(),
            1,
            "{screen}"
        );
        driver.submit_and_finish("look", "All done.").await;
        let sent = driver.model_call(1).await;
        assert!(!sent.contains("Read-only thread"), "{sent}");
        driver
    })
    .await;
}

/// A switch the host answered but queued behind a running turn isn't
/// confirmed until the host reports it applied, as Codex confirms from the
/// settings report and not from the answer: reconnected while that turn
/// still runs, the TUI says the server hasn't it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_switch_queued_behind_a_turn_is_unconfirmed_on_reconnecting() {
    use koda_client::protocol::methods::ThreadRead;
    use koda_client::protocol::state::TrustMode;
    use koda_client::protocol::thread::{ThreadReadParams, ThreadResumeResponse};
    let server = FakeLlmServer::spawn().await;
    let replies = Mutex::new(VecDeque::from([
        tool_calls(&[("call_1", "Bash", wait_for_go())]),
        text("Main done."),
    ]));
    server
        .mount_fn("POST", r".*/chat/completions$", move |_| {
            replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| text("(no more replies)"))
        })
        .await;
    let mut tui = TestTui::start_on(server).await;
    super::start_turn(&tui.ctx, "work on it").await;
    super::read_until(&mut tui.ctx, super::is_turn_started).await;
    // Shift+Tab: the host answers, and queues it behind the turn.
    tui.ctx.mode = TrustMode::Plan;
    tui.ctx.send_mode().await;
    let mut read = tui
        .ctx
        .client
        .request::<ThreadRead>(ThreadReadParams {
            thread_id: tui.ctx.thread.id.clone(),
            include_turns: true,
        })
        .await
        .unwrap();
    // What the thread runs with until the turn ends: Auto.
    assert_eq!(tui.ctx.settings.mode, TrustMode::Auto);
    read.thread.settings = Some(Box::new(tui.ctx.settings.clone()));
    let started = ThreadResumeResponse {
        thread: read.thread,
    };
    assert!(
        tui.ctx.resumed_after_reconnect(&started).is_some(),
        "the turn runs"
    );
    assert!(
        tui.ctx.mode_dropped,
        "an answer was taken for the switch applied"
    );
    assert_eq!(tui.ctx.mode, TrustMode::Auto);
    // The host applies it as the turn ends, and the TUI shows it then.
    tui.run(async |driver: Driver| {
        go(&driver);
        driver.wait_for_screen("PLAN").await;
        driver
    })
    .await;
}

/// Typing in the `/resume` picker searches what was said: a thread whose
/// name doesn't have the word is listed with the words around it, the typed
/// text stays out of the input box, and Enter resumes the thread found.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn typing_in_the_picker_finds_a_thread_by_what_was_said() {
    let replies = vec![
        text("The zebra crossing is the safe place."),
        text("All done."),
        text("All done."),
    ];
    let driver = TestTui::start(replies)
        .await
        .run(async |driver: Driver| {
            driver
                .submit_and_finish("bravo thread words", "zebra crossing")
                .await;
            driver
        })
        .await;
    let bravo = driver.threads().await[0].clone();
    let (driver, charlie) = one_turn(
        TestTui::start_again(driver, None).await,
        "charlie thread words",
    )
    .await;
    assert_ne!(bravo, charlie);

    let tui = TestTui::start_again(driver, None).await;
    tui.run(async |driver: Driver| {
        driver.submit("/resume").await;
        driver.wait_for_screen("Threads").await;
        let listed = picker_lines(&driver.screen(), "Threads");
        assert!(listed.contains(&charlie[..8]), "{listed}");

        driver.type_keys("zebra");
        // The host's answer: bravo, by its reply, where its date was.
        driver.wait_for_screen("The zebra crossing").await;
        let screen = driver.screen();
        let listed = picker_lines(&screen, "Threads matching \"zebra\"");
        let row = listed
            .lines()
            .find(|line| line.contains(&bravo[..8]))
            .unwrap_or_else(|| panic!("bravo isn't listed:\n{listed}"));
        assert!(row.contains("bravo thread words"), "{row}");
        assert!(
            row.contains("The zebra crossing is the safe place."),
            "{row}"
        );
        assert!(!listed.contains(&charlie[..8]), "{listed}");
        let typed = crate::test_tui::input_box(&screen);
        assert!(!typed.contains("zebra"), "typed into the prompt: {typed}");

        driver.press(KeyCode::Enter);
        driver
            .wait_for_screen(&format!("Resumed thread {}", &bravo[..8]))
            .await;
        driver.wait_for_screen("thread resumed").await;
        driver.submit_and_finish("bravo again", "All done.").await;
        let sent = driver.model_call(3).await;
        assert!(sent.contains("bravo thread words"), "{sent}");
        assert!(!sent.contains("charlie thread words"), "{sent}");
        driver
    })
    .await;
}

/// `/init` asks the model to write AGENTS.md, as Codex's `/init` does, and
/// leaves an existing instruction file alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn init_asks_for_agents_md_unless_there_is_one() {
    let tui = TestTui::start(vec![text("All done.")]).await;
    tui.run(async |driver: Driver| {
        driver.submit("/init").await;
        let sent = driver.model_call(1).await;
        assert!(sent.contains("Create an AGENTS.md file"), "{sent}");
        driver.wait_for_screen("All done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;

        std::fs::write(driver.project.path().join("AGENTS.md"), "# Notes\n").unwrap();
        driver.submit("/init").await;
        driver.wait_for_screen("AGENTS.md already exists").await;
        assert_eq!(driver.model_calls().await, 1);
        driver
    })
    .await;
}

/// `/feedback` asks Codex's three questions (what kind, logs or not, a
/// note) and saves a ZIP with the report, the log and the thread's rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn feedback_saves_a_report_with_the_thread() {
    let tui = TestTui::start(vec![text("All done.")]).await;
    let driver = tui
        .run(async |driver: Driver| {
            driver.submit_and_finish("hello", "All done.").await;

            driver.submit("/feedback").await;
            driver.wait_for_screen("How was this?").await;
            // "bug" comes first, then "yes" to the logs.
            driver.press(KeyCode::Enter);
            driver
                .wait_for_screen("Include logs and thread history?")
                .await;
            driver.press(KeyCode::Enter);
            driver.wait_for_screen("Note (optional)").await;
            driver.type_keys("it hung");
            driver.wait_for_screen("it hung").await;
            driver.press(KeyCode::Enter);
            driver.wait_for_screen("Feedback saved").await;
            driver.wait_for_screen("open an issue").await;
            driver
        })
        .await;

    let dir = driver.config_dir().join("feedback");
    let zip = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "zip"))
        .expect("a feedback ZIP");
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip).unwrap()).unwrap();
    let names: Vec<String> = archive
        .file_names()
        .map(|name| name.unwrap().to_string())
        .collect();
    assert!(names.contains(&"report.json".to_string()), "{names:?}");
    assert!(
        names.iter().any(|n| n.ends_with("/koda-logs.log")),
        "{names:?}"
    );
    assert!(names.iter().any(|n| n.contains("/thread-")), "{names:?}");
    let mut report = String::new();
    std::io::Read::read_to_string(&mut archive.by_name("report.json").unwrap(), &mut report)
        .unwrap();
    assert!(report.contains("\"reason\": \"it hung\""), "{report}");
    assert!(report.contains("\"classification\": \"bug\""), "{report}");
}

/// `/side` asks in a fork with Codex's side instructions and boundary, and
/// Ctrl+C returns: the main thread goes on without the side question, and
/// the side conversation is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn side_asks_in_a_fork_and_ctrl_c_returns() {
    let tui = TestTui::start(vec![text("All done."); 3]).await;
    let driver = tui
        .run(async |driver: Driver| {
            driver.submit_and_finish("pick a colour", "All done.").await;

            driver.submit("/side which colour was it").await;
            driver.wait_for_screen("side conversation").await;
            let sent = driver.model_call(2).await;
            assert!(sent.contains("You are in a side conversation"), "{sent}");
            assert!(sent.contains("side_conversation_boundary"), "{sent}");
            assert!(sent.contains("pick a colour"), "history lost: {sent}");
            assert!(sent.contains("which colour was it"), "{sent}");
            driver.wait_for_screen_without(BUSY_PROMPT).await;
            driver.wait_for_screen("Ask a side question").await;

            driver.key(ctrl('c'));
            driver.wait_for_screen("Back in the main thread").await;
            driver.submit_and_finish("carry on", "All done.").await;
            let sent = driver.model_call(3).await;
            assert!(sent.contains("pick a colour"), "{sent}");
            assert!(sent.contains("carry on"), "{sent}");
            assert!(
                !sent.contains("which colour was it"),
                "the side leaked: {sent}"
            );
            assert!(!sent.contains("side conversation"), "{sent}");
            driver
        })
        .await;

    let threads = driver.threads().await;
    assert_eq!(threads.len(), 1, "the side conversation was kept");
    assert!(
        driver
            .stored_messages(&threads[0])
            .await
            .contains("carry on")
    );
}

/// The connection lost in a side conversation: back in the main thread,
/// the side conversation's fork is deleted, as Ctrl+C deletes it. The test
/// TUI's host runs in its process, with nothing to reconnect to, so the
/// test runs what `reconnect` does on either side of the new connection, on
/// the connection the TUI has.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_reconnect_in_a_side_conversation_deletes_its_fork() {
    use super::sub_agents::stored;
    let mut tui = TestTui::start(vec![text("All done.")]).await;
    let main = tui.ctx.thread.id.clone();
    super::start_turn(&tui.ctx, "pick a colour").await;
    super::read_until(&mut tui.ctx, |message| {
        matches!(
            message,
            koda_client::ServerEvent::Notification(
                koda_client::protocol::ServerNotification::TurnCompleted(_)
            )
        )
    })
    .await;
    tui.ctx.enter_side("which colour was it", None).await;
    let fork = tui.ctx.thread.id.clone();
    assert_ne!(fork, main);
    assert!(stored(&tui.ctx, &fork).await, "no fork to delete");
    // Switched in the side conversation, which goes with it.
    tui.ctx.mode = koda_client::protocol::state::TrustMode::Plan;

    let left = tui
        .ctx
        .leave_side_for_reconnect()
        .expect("it left the side");
    assert_eq!(tui.ctx.thread.id, main, "the thread to resume");
    assert_eq!(
        tui.ctx.mode,
        koda_client::protocol::state::TrustMode::Auto,
        "the side conversation's mode stayed"
    );
    tui.ctx.back_in_main_after_reconnect(left).await;
    assert!(tui.ctx.side.is_none());
    assert!(!stored(&tui.ctx, &fork).await, "the fork was kept");
    assert!(stored(&tui.ctx, &main).await);

    tui.run(async |driver: Driver| {
        driver
            .wait_for_screen("The side conversation ended with the connection")
            .await;
        driver
    })
    .await;
}

/// The connection lost in a side conversation opened on a thread archived
/// while the TUI was in it: back in the main thread, it stays closed, as
/// leaving the side conversation leaves it, and opens again with the next
/// prompt, not with the reconnect.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_reconnect_in_a_side_conversation_keeps_an_archived_main_closed() {
    let mut tui = TestTui::start(vec![text("All done.")]).await;
    let main = tui.ctx.thread.id.clone();
    super::start_turn(&tui.ctx, "pick a colour").await;
    super::read_until(&mut tui.ctx, |message| {
        matches!(
            message,
            koda_client::ServerEvent::Notification(
                koda_client::protocol::ServerNotification::TurnCompleted(_)
            )
        )
    })
    .await;
    // Archived while the TUI was in it, as the host's notice leaves it.
    tui.ctx.host_thread.clear();
    tui.ctx.archived_in = main.clone();
    tui.ctx.enter_side("which colour was it", None).await;
    assert!(tui.ctx.side.is_some(), "no side conversation");

    let left = tui
        .ctx
        .leave_side_for_reconnect()
        .expect("it left the side");
    assert_eq!(tui.ctx.thread.id, main);
    assert_eq!(tui.ctx.host_thread, "", "the archived thread was opened");
    assert_eq!(tui.ctx.archived_in, main);
    tui.ctx.back_in_main_after_reconnect(left).await;
}

/// `/review` asks the host for a review of the thread's changes
/// (`review/start`): its banner and findings are drawn, the reviewer's
/// request is Codex's rubric without the conversation, and the thread's
/// history keeps the review, so its next prompt goes out with it, as
/// Codex's review hands its results to the thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn review_lists_findings_and_the_next_prompt_carries_them() {
    let findings = json!({
        "findings": [{
            "title": "[P1] Off by one in the loop",
            "body": "The loop skips the last item.",
            "confidence_score": 0.9,
            "priority": 1,
            "code_location": {
                "absolute_file_path": "/tmp/x/src/lib.rs",
                "line_range": {"start": 3, "end": 4}
            }
        }],
        "overall_correctness": "patch is incorrect",
        "overall_explanation": "It drops data.",
        "overall_confidence_score": 0.8
    })
    .to_string();
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", move |request| {
            let body = String::from_utf8_lossy(&request.body);
            if body.contains("Review guidelines") {
                text(&findings)
            } else {
                text("All done.")
            }
        })
        .await;
    let tui = TestTui::start_on(server).await;
    let driver = tui
        .run(async |driver: Driver| {
            driver.submit_and_finish("make a change", "All done.").await;

            driver.submit("/review").await;
            let sent = driver.model_call(2).await;
            assert!(sent.contains("Review guidelines"), "{sent}");
            assert!(sent.contains("Review the current code changes"), "{sent}");
            assert!(
                !sent.contains("make a change"),
                "the review saw the thread: {sent}"
            );
            driver.wait_for_screen("review: current changes").await;
            driver.wait_for_screen("Review of current changes").await;
            driver.wait_for_screen("[P1] Off by one in the loop").await;
            driver.wait_for_screen("It drops data.").await;
            // A prompt sent before the review's turn has ended is refused.
            driver.wait_for_screen_without(BUSY_PROMPT).await;

            driver.submit_and_finish("fix the P1", "All done.").await;
            let sent = driver.model_call(3).await;
            assert!(sent.contains("<user_action>"), "{sent}");
            assert!(sent.contains("Off by one in the loop"), "{sent}");
            assert!(sent.contains("make a change"), "{sent}");
            assert!(!sent.contains("Review guidelines"), "{sent}");
            driver
        })
        .await;

    // The thread keeps the prompt after the review, and the review.
    let mut kept = false;
    for thread in driver.threads().await {
        let stored = driver.stored_messages(&thread).await;
        kept |= stored.contains("fix the P1") && stored.contains("<user_action>");
    }
    assert!(kept, "the thread's history keeps the review");
}

/// Ctrl+C back from a side conversation while the main thread's turn runs:
/// the TUI follows that turn at once, without waiting for a settings
/// report, which the host sends only once the turn has ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn ctrl_c_back_to_a_running_turn_follows_it_at_once() {
    let server = FakeLlmServer::spawn().await;
    let main = Mutex::new(VecDeque::from([
        tool_calls(&[("call_1", "Bash", wait_for_go())]),
        text("Main done."),
    ]));
    server
        .mount_fn("POST", r".*/chat/completions$", move |request| {
            if String::from_utf8_lossy(&request.body).contains("You are in a side conversation") {
                return text("Side answer.");
            }
            main.lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| text("(no more replies)"))
        })
        .await;
    let tui = TestTui::start_on(server).await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        driver.model_call(1).await;
        driver.wait_for_screen(BUSY_PROMPT).await;
        // Until its turn has ended, a moment after the answer shows, Ctrl+C
        // stops that turn.
        driver
            .submit_and_finish("/side what now", "Side answer.")
            .await;

        driver.key(ctrl('c'));
        driver.wait_for_screen("Back in the main thread").await;
        driver.wait_for_screen(BUSY_PROMPT).await;
        go(&driver);
        driver.wait_for_screen("Main done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// A second `/side` while the first is being answered is refused, and the first
/// answer still shows. The TUI had left the turn for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_second_side_question_does_not_cost_the_first_its_answer() {
    let tui = TestTui::start(vec![
        text("First answer."),
        tool_calls(&[("call_1", "Bash", wait_for_go())]),
        text("Side answer."),
    ])
    .await;
    tui.run(async |driver: Driver| {
        driver
            .submit_and_finish("first prompt", "First answer.")
            .await;
        driver.submit("/side what now").await;
        driver.model_call(2).await;
        driver.wait_for_screen(BUSY_PROMPT).await;
        driver.submit("/btw and then").await;
        driver.wait_for_screen("Another conversation is open").await;
        go(&driver);
        driver.wait_for_screen("Side answer.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
            .wait_for_screen_that(
                |s| crate::test_tui::input_box(s).contains("/sideandthen"),
                "keep the question",
            )
            .await;
        driver.key(ctrl('c'));
        driver.wait_for_screen("Ask a side question").await;
        driver.key(ctrl('c'));
        driver.wait_for_screen("Back in the main thread").await;
        driver
    })
    .await;
}

/// A review asks nothing, as Codex's reviewer runs with approvals off: its
/// call that would need a yes is refused without a dialog, and the review
/// finishes. A background command that exits meanwhile wakes the thread
/// once the review's turn has ended, and the TUI follows that turn, with
/// its approval.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_review_asks_nothing_and_a_turn_woken_after_it_is_followed() {
    let mut background = wait_for_go();
    background["background"] = json!(true);
    let main = Mutex::new(VecDeque::from([
        tool_calls(&[("call_1", "Bash", background)]),
        text("Started."),
        tool_calls(&[("call_2", "Bash", asked_write("a.txt"))]),
        text("Woke up."),
    ]));
    let review = Mutex::new(VecDeque::from([
        tool_calls(&[("call_r", "Bash", asked_write("r.txt"))]),
        text("Nothing to flag."),
    ]));
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", move |request| {
            let queue = if String::from_utf8_lossy(&request.body).contains("Review guidelines") {
                &review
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
    let tui = TestTui::start_on(server).await;
    let driver = tui
        .run(async |driver: Driver| {
            driver.submit_and_finish("first prompt", "Started.").await;

            // A dialog would hold the review: it finishing says none came.
            driver.submit("/review").await;
            driver.wait_for_screen("Nothing to flag.").await;
            driver.wait_for_screen_without(BUSY_PROMPT).await;

            go(&driver);
            driver.wait_for_screen("[n] reject").await;
            driver.press(KeyCode::Char('y'));
            driver.wait_for_screen("Woke up.").await;
            driver.wait_for_screen_without(BUSY_PROMPT).await;
            driver
        })
        .await;
    assert!(driver.project.path().join("a.txt").exists());
    assert!(!driver.project.path().join("r.txt").exists());
}

/// `/archive` asks first, as Codex's TUI does: Enter alone keeps the
/// thread; "Yes, archive" archives it and the TUI quits, its thread out
/// of the list.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn archive_asks_then_archives_and_quits() {
    let tui = TestTui::start(vec![text("All done.")]).await;
    let (driver, id) = one_turn(tui, "alpha thread words").await;

    let tui = TestTui::start_again(driver, Some(crate::thread_id::Resume::Id(id.clone()))).await;
    let driver = tui
        .run(async |driver: Driver| {
            // No is first: Enter keeps the thread.
            driver.submit("/archive").await;
            driver.wait_for_screen("Archive this thread?").await;
            driver.press(KeyCode::Enter);
            driver.wait_for_screen_without("Archive this thread?").await;
            assert!(driver.threads().await.contains(&id));

            // Yes archives it, and the TUI quits by itself.
            driver.submit("/archive").await;
            driver.wait_for_screen("Yes, archive").await;
            driver.press(KeyCode::Down);
            driver.press(KeyCode::Enter);
            driver
        })
        .await;
    assert!(
        !driver.threads().await.contains(&id),
        "the archived thread is still listed"
    );
}

/// In the `/resume` picker, as in Codex's: Ctrl+A archives the thread
/// selected and takes it off the list; Tab lists the archived threads,
/// and Enter on one brings it back and opens it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn the_picker_archives_lists_archived_and_brings_one_back() {
    let tui = TestTui::start(vec![text("All done."); 3]).await;
    let (driver, bravo) = one_turn(tui, "bravo thread words").await;
    let (driver, charlie) = one_turn(
        TestTui::start_again(driver, None).await,
        "charlie thread words",
    )
    .await;

    let tui = TestTui::start_again(driver, None).await;
    let driver = tui
        .run(async |driver: Driver| {
            driver.submit("/resume").await;
            driver.wait_for_screen("Threads").await;
            driver.type_keys("bravo");
            driver.wait_for_screen("Threads matching \"bravo\"").await;
            driver.key(ctrl('a'));
            driver
                .wait_for_screen(&format!("Archived thread {}", &bravo[..8]))
                .await;
            assert!(!driver.threads().await.contains(&bravo));

            // Tab: the archived threads, bravo among them and charlie not.
            for _ in 0.."bravo".len() {
                driver.press(KeyCode::Backspace);
            }
            driver.wait_for_screen_without("matching").await;
            driver.press(KeyCode::Tab);
            driver.wait_for_screen("Archived threads").await;
            let listed = picker_lines(&driver.screen(), "Archived threads");
            assert!(listed.contains(&bravo[..8]), "{listed}");
            assert!(!listed.contains(&charlie[..8]), "{listed}");

            // Enter brings it back and opens it.
            driver.press(KeyCode::Enter);
            driver.wait_for_screen("bravo thread words").await;
            driver.wait_for_screen("Resumed thread").await;
            driver
        })
        .await;
    assert!(driver.threads().await.contains(&bravo));
}

/// `[tui] vim_mode_default` starts each thread's input box in vim's Insert
/// mode, as Codex builds each thread's composer: `/vim` switches it in that
/// thread only. A side conversation's box is its own, and the main
/// thread's comes back as it was, in Insert mode; `/fork` and `/new` start
/// as the config says.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn vim_mode_default_starts_each_thread_in_vim() {
    let server = koda_test_utils::openai::model(vec![
        text("All done."),
        text("Side answer."),
        text("Second side answer."),
    ])
    .await;
    let tui = TestTui::start_with(
        server,
        tempfile::tempdir().unwrap(),
        "[tui]\nvim_mode_default = true\n",
    )
    .await;
    tui.run(async |driver: Driver| {
        driver.wait_for_screen("VIM:Insert").await;
        driver.submit_and_finish("pick a colour", "All done.").await;

        // The side conversation's box starts afresh; `/vim` there leaves
        // the main thread's on, in Insert mode. A command is refused until
        // the turn has ended, a moment after its answer shows.
        driver
            .submit_and_finish("/side which colour was it", "Side answer.")
            .await;
        driver.wait_for_screen("VIM:Insert").await;
        driver.submit("/vim").await;
        driver.wait_for_screen_without("VIM:").await;
        driver.key(ctrl('c'));
        driver.wait_for_screen("Back in the main thread").await;
        driver.wait_for_screen("VIM:Insert").await;

        // With the main thread's off, a side conversation still starts on.
        driver.submit("/vim").await;
        driver.wait_for_screen_without("VIM:").await;
        driver
            .submit_and_finish("/side and the shade", "Second side answer.")
            .await;
        driver.wait_for_screen("VIM:Insert").await;
        driver.key(ctrl('c'));
        driver.wait_for_screen_without("VIM:").await;

        driver.submit("/fork").await;
        driver.wait_for_screen("VIM:Insert").await;
        driver.submit("/vim").await;
        driver.wait_for_screen_without("VIM:").await;
        driver.submit("/new").await;
        driver.wait_for_screen("new thread").await;
        driver.wait_for_screen("VIM:Insert").await;
        driver
    })
    .await;
}

/// The thread the TUI is in, archived elsewhere, starts its input box as
/// the config says, as Codex builds the composer of a thread it resumes; a
/// `/vim` after that holds when the next prompt opens it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn vim_mode_starts_afresh_when_the_thread_is_archived() {
    use koda_client::protocol::methods::{ThreadArchive, ThreadUnarchive};
    use koda_client::protocol::thread::{ThreadArchiveParams, ThreadUnarchiveParams};
    let server = koda_test_utils::openai::model(vec![text("All done."), text("Again.")]).await;
    let tui = TestTui::start_with(
        server,
        tempfile::tempdir().unwrap(),
        "[tui]\nvim_mode_default = true\n",
    )
    .await;
    let requests = tui.ctx.client.request_handle();
    let thread_id = tui.ctx.thread.id.clone();
    tui.run(async |driver: Driver| {
        driver.submit_and_finish("first words", "All done.").await;
        driver.submit("/vim").await;
        driver.wait_for_screen_without("VIM:").await;
        let archive = ThreadArchiveParams {
            thread_id: thread_id.clone(),
            discard_worktree_changes: None,
        };
        requests.request::<ThreadArchive>(archive).await.unwrap();
        driver.wait_for_screen("This thread was archived").await;
        driver.wait_for_screen("VIM:Insert").await;
        driver.submit("/vim").await;
        driver.wait_for_screen_without("VIM:").await;
        let unarchive = ThreadUnarchiveParams { thread_id };
        requests
            .request::<ThreadUnarchive>(unarchive)
            .await
            .unwrap();
        driver.submit_and_finish("carry on", "Again.").await;
        let screen = driver.screen();
        assert!(!screen.contains("VIM:"), "{screen}");
        driver
    })
    .await;
}

/// `/side` as Codex's: refused before the thread's first message, and the
/// side conversation keeps the user's own developer instructions, with the
/// side ones after them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn side_waits_for_a_first_message_and_keeps_the_users_instructions() {
    let server = koda_test_utils::openai::model(vec![text("All done."); 2]).await;
    let tui = TestTui::start_with(
        server,
        tempfile::tempdir().unwrap(),
        "developer_instructions = \"Answer in haiku.\"\n",
    )
    .await;
    tui.run(async |driver: Driver| {
        driver.submit("/side anything yet").await;
        driver.wait_for_screen("Send a message first").await;
        assert_eq!(driver.model_calls().await, 0);

        driver.submit_and_finish("pick a colour", "All done.").await;
        driver.submit("/side which colour was it").await;
        driver.wait_for_screen("side conversation").await;
        let sent = driver.model_call(2).await;
        let own = sent
            .find("Answer in haiku.")
            .expect("the user's instructions");
        let side = sent
            .find("You are in a side conversation")
            .expect("the side instructions");
        assert!(own < side, "the side instructions came first: {sent}");
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver.key(ctrl('c'));
        driver.wait_for_screen("Back in the main thread").await;
        driver
    })
    .await;
}

/// The context meter shows how full a thread was left as soon as it opens, by
/// `/resume` or at the start, and starts over with a new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn the_meter_shows_how_full_a_resumed_thread_is() {
    use koda_test_utils::openai::{model, sse_message};
    // Half of what is left of the window after Codex's 12,000 for the prompt.
    let half = sse_message(&json!({"content": "All done."}), 56_000, 0);
    let tui = TestTui::start_with(
        model(vec![half, text("All done.")]).await,
        tempfile::tempdir().unwrap(),
        "model_context_window = 100000\n",
    )
    .await;
    let (driver, id) = one_turn(tui, "bravo thread words").await;
    let tui = TestTui::start_again(driver, None).await;
    let driver = tui
        .run(async |driver: Driver| {
            driver.wait_for_screen("100% context left").await;
            driver.submit(&format!("/resume {id}")).await;
            driver.wait_for_screen("50% context left").await;
            driver.submit("/new").await;
            driver.wait_for_screen("100% context left").await;
            driver
        })
        .await;
    let resume = crate::thread_id::Resume::Id(id);
    let tui = TestTui::start_again(driver, Some(resume)).await;
    tui.run(async |driver: Driver| {
        driver.wait_for_screen("50% context left").await;
        // A side conversation is a copy, and the way back is to the thread as
        // it was.
        driver.submit("/side what was it").await;
        driver.wait_for_screen("Ask a side question").await;
        driver.key(ctrl('c'));
        driver.wait_for_screen("Back in the main thread").await;
        driver.wait_for_screen("50% context left").await;
        driver
    })
    .await;
}

/// Ctrl+C on the empty prompt of a side conversation goes back while its turn
/// still runs. The turn ends with it, and what was queued there goes nowhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn ctrl_c_leaves_a_side_conversation_that_still_answers() {
    let tui = TestTui::start(vec![
        text("All done."),
        tool_calls(&[("call_1", "Bash", super::wait_for_go())]),
        text("Main again."),
    ])
    .await;
    tui.run(async |driver: Driver| {
        driver.submit_and_finish("pick a colour", "All done.").await;
        driver.submit("/side which colour was it").await;
        driver.model_call(2).await;
        driver.wait_for_screen("while [ ! -e go ]").await;
        driver.type_keys("queued on the side");
        driver.press(KeyCode::Tab);
        driver.wait_for_screen("Queued: queued on the side").await;

        driver.key(ctrl('c'));
        driver.wait_for_screen("Back in the main thread").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        let screen = driver.screen();
        assert!(!screen.contains(crate::test_tui::INTERRUPTED), "{screen}");
        assert!(!input_box(&screen).contains("queued"), "{screen}");

        driver.submit_and_finish("carry on", "Main again.").await;
        let sent = driver.model_call(3).await;
        assert!(sent.contains("carry on"), "{sent}");
        assert!(!sent.contains("on the side"), "the side leaked: {sent}");
        driver
    })
    .await;
}
