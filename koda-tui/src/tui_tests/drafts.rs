//! What is being typed is the user's message, or their key: no request takes
//! a letter of it for an answer, and no dialog or key throws it away.

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use koda_test_utils::openai::{text, tool_calls};
use serde_json::json;

use super::sub_agents::is_request;
use super::{IDLE_HINT, asked_write, ctrl, esc, go, read_until, start_turn, wait_for_go};
use crate::test_tui::{BUSY_PROMPT, Driver, TestTui, input_box};

/// Clear the box, which the TUI quits with Ctrl+D only when empty.
async fn empty_box(driver: &Driver) {
    driver.wait_for_screen_without(BUSY_PROMPT).await;
    driver.key(ctrl('c'));
    driver.wait_for_screen(IDLE_HINT).await;
}

/// A request that comes while a message is typed waits for the typing to rest:
/// a `y` of the message ran the command. Then only a plain letter answers it,
/// and the message is still there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn typing_a_message_answers_no_request() {
    let mut tui = TestTui::start(vec![
        tool_calls(&[("call_1", "Bash", asked_write("a.txt"))]),
        text("Main done."),
    ])
    .await;
    start_turn(&tui.ctx, "first prompt").await;
    let read = read_until(&mut tui.ctx, is_request).await;
    let press = |c: char| Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    // Each letter counts, one that leaves the box empty as well.
    for keys in [vec![press('s')], vec![press('s'), Event::Key(ctrl('c'))]] {
        tui.ctx.typed_at = None;
        for key in keys {
            tui.ctx.handle_idle_event(key).await.unwrap();
        }
        assert!(tui.ctx.typed_at.is_some());
    }
    let request = read.iter().find(|m| is_request(m)).unwrap();
    tui.ctx.take_request(request);
    assert!(tui.ctx.menu.is_none() && tui.ctx.has_request());
    // Rested. The turn it belongs to goes on, with what it sent.
    tui.ctx.typed_at = None;
    tui.ctx.show_next_request();
    assert!(!tui.ctx.menu.is_none());
    tui.ctx.menu = crate::tui_types::MenuContent::None;
    for c in "my words".chars() {
        tui.ctx.handle_idle_event(press(c)).await.unwrap();
    }
    tui.ctx.held.extend(read);
    tui.run(async |driver: Driver| {
        driver.wait_for_screen("[y]").await;
        // The input box's own keys, not a yes.
        driver.key(ctrl('y'));
        driver.key(ctrl('a'));
        driver.press(KeyCode::Char('n'));
        driver.wait_for_screen("Main done.").await;
        assert!(!driver.project.path().join("a.txt").exists());
        let screen = driver.screen();
        assert!(input_box(&screen).contains("mywords"), "{screen}");
        empty_box(&driver).await;
        driver
    })
    .await;
}

/// A question that takes the input box doesn't take the message in it for its
/// answer, and gives it back; `f` on an approval does, too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_dialog_gives_the_message_back() {
    let tui = TestTui::start(vec![
        tool_calls(&[("call_1", "Bash", wait_for_go())]),
        tool_calls(&[("call_2", "AskUser", json!({"question": "Which one?"}))]),
        tool_calls(&[("call_3", "Bash", asked_write("a.txt"))]),
        text("Main done."),
    ])
    .await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        driver.model_call(1).await;
        driver.wait_for_screen(BUSY_PROMPT).await;
        driver.type_keys("my message");
        driver
            .wait_for_screen_that(|s| input_box(s).contains("mymessage"), "take it")
            .await;
        go(&driver);
        driver.wait_for_screen("Answer:").await;
        assert!(!input_box(&driver.screen()).contains("mymessage"));
        driver.type_keys("blue");
        driver.press(KeyCode::Enter);
        let sent = driver.model_call(3).await;
        assert!(
            sent.contains("blue") && !sent.contains("my message"),
            "{sent}"
        );
        driver.wait_for_screen("[y]").await;
        driver.press(KeyCode::Char('f'));
        driver.wait_for_screen("Feedback:").await;
        driver.type_keys("not there");
        driver.press(KeyCode::Enter);
        let sent = driver.model_call(4).await;
        assert!(
            sent.contains("not there") && !sent.contains("my message"),
            "{sent}"
        );
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
            .wait_for_screen_that(|s| input_box(s).contains("mymessage"), "give it back")
            .await;
        empty_box(&driver).await;
        driver
    })
    .await;
}

/// A key typed into `/key` as a turn starts by itself is stored. It went to
/// the model, in clear.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_key_typed_as_a_turn_starts_goes_to_no_model() {
    let mut tui = TestTui::start(vec![
        tool_calls(&[("call_1", "Bash", wait_for_go())]),
        text("Main done."),
        text("Second answer."),
    ])
    .await;
    let provider = tui.ctx.providers.find("openai").unwrap().clone();
    tui.ctx.prompt_mode = crate::tui_types::PromptMode::WizardInput {
        label: "API key for openai".into(),
        mask: true,
    };
    tui.ctx.provider_wizard = Some(crate::tui_types::ProviderWizard::ApiKeyOnly { provider });
    start_turn(&tui.ctx, "first prompt").await;
    tui.run(async |driver: Driver| {
        driver.model_call(1).await;
        driver.wait_for_screen("Bash").await;
        driver.type_keys("sk-made-");
        go(&driver);
        driver.wait_for_screen("Main done.").await;
        driver.type_keys("up");
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("OPENAI_API_KEY set").await;
        driver.wait_for_screen(IDLE_HINT).await;
        driver.submit("second prompt").await;
        let sent = driver.model_call(3).await;
        assert!(!sent.contains("sk-made"), "{sent}");
        assert!(!driver.screen().contains("sk-made-up"));
        driver
    })
    .await;
}

/// The keys that went through the history, or cleared the box, over a message
/// being written: it stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn moving_around_a_message_does_not_lose_it() {
    let tui = TestTui::start(vec![text("First answer.")]).await;
    tui.run(async |driver: Driver| {
        driver
            .submit_and_finish("first prompt", "First answer.")
            .await;
        let kept = async |what: &str| {
            driver
                .wait_for_screen_that(|s| input_box(s).contains("first"), what)
                .await;
            driver
                .wait_for_screen_that(|s| input_box(s).contains("lastline"), what)
                .await;
        };
        driver.type_keys("first line");
        driver.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT));
        driver.type_keys("last line");
        driver.press(KeyCode::Up);
        driver.type_keys("X");
        driver.press(KeyCode::Down);
        kept("keep it with the arrows").await;
        driver.key(ctrl('r'));
        driver.type_keys("prompt");
        driver.key(esc());
        driver.type_keys("Z");
        driver
            .wait_for_screen_that(|s| input_box(s).contains("lineZ"), "go on after it")
            .await;
        kept("keep it after the search").await;
        // Emptied, the history is there as before, and a line unchanged goes on through it.
        driver.key(ctrl('c'));
        driver.wait_for_screen(IDLE_HINT).await;
        driver.press(KeyCode::Up);
        driver
            .wait_for_screen_that(|s| input_box(s).contains("firstprompt"), "recall")
            .await;
        driver.press(KeyCode::Down);
        driver.wait_for_screen(IDLE_HINT).await;
        // In vim one Esc ends Insert mode, and more clear nothing.
        driver.submit("/vim").await;
        driver.wait_for_screen("Vim mode: ON").await;
        driver.wait_for_screen("VIM:Normal").await;
        driver.press(KeyCode::Char('i'));
        driver.wait_for_screen("VIM:Insert").await;
        driver.type_keys("first line lastline");
        driver.key(esc());
        driver.wait_for_screen("VIM:Normal").await;
        driver.key(esc());
        driver.key(esc());
        driver.press(KeyCode::Char('A'));
        driver.wait_for_screen("VIM:Insert").await;
        driver.type_keys("Z");
        driver
            .wait_for_screen_that(|s| input_box(s).contains("lineZ"), "go on after it")
            .await;
        kept("keep it in vim").await;
        empty_box(&driver).await;
        driver
    })
    .await;
}

/// `/side` as a request waits for the typing to rest: the request isn't left
/// behind with the turn, and the question comes back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_side_question_does_not_lose_a_request() {
    let mut tui = TestTui::start(vec![
        tool_calls(&[("call_1", "Bash", asked_write("a.txt"))]),
        text("Main done."),
    ])
    .await;
    start_turn(&tui.ctx, "first prompt").await;
    let read = read_until(&mut tui.ctx, is_request).await;
    tui.ctx.held.extend(read);
    tui.ctx.typed_at = Some(std::time::Instant::now());
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let question = "why".to_string();
    let side = crate::inference::TurnCommand::Side { question };
    tx.send(side).await.unwrap();
    let turn = crate::tui_context::TurnRequest::Watch {
        turn_id: "followed".into(),
        waiting: Vec::new(),
    };
    // The turn is followed until the test's time is up: `/side` doesn't leave it.
    let wait = std::time::Duration::from_millis(500);
    let followed = tui.ctx.run_inference_turn(turn, &tx, &mut rx);
    assert!(tokio::time::timeout(wait, followed).await.is_err());
    assert!(tui.ctx.side_from_turn.is_none() && tui.ctx.has_request());
    assert_eq!(tui.ctx.textarea.text(), "/side why");
}

/// Ctrl+R in the box of an API key does nothing: the key came back in the
/// prompt box, in clear.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_key_is_no_draft() {
    let mut tui = TestTui::start(vec![]).await;
    let provider = tui.ctx.providers.find("openai").unwrap().clone();
    tui.ctx.prompt_mode = crate::tui_types::PromptMode::WizardInput {
        label: "API key for openai".into(),
        mask: true,
    };
    tui.ctx.provider_wizard = Some(crate::tui_types::ProviderWizard::ApiKeyOnly { provider });
    for key in [
        Event::Paste("sk-made-up".into()),
        Event::Key(ctrl('r')),
        Event::Key(esc()),
    ] {
        tui.ctx.handle_idle_event(key).await.unwrap();
    }
    tui.ctx.close_wizard();
    tui.ctx.show_next_request();
    assert_eq!(tui.ctx.textarea.text(), "");
    assert_eq!(tui.ctx.set_aside, None);
}

/// A message that begins with `/` isn't sent during a turn, and stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_refused_message_stays_in_the_box() {
    let tui = TestTui::start(vec![
        tool_calls(&[("call_1", "Bash", wait_for_go())]),
        text("Main done."),
    ])
    .await;
    tui.run(async |driver: Driver| {
        driver.submit("first prompt").await;
        driver.wait_for_screen(BUSY_PROMPT).await;
        driver.type_keys("/etc/hosts is wrong");
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("disabled during inference").await;
        assert!(input_box(&driver.screen()).contains("/etc/hostsiswrong"));
        go(&driver);
        driver.wait_for_screen("Main done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        empty_box(&driver).await;
        driver
    })
    .await;
}

/// A file whose name has a space, picked from the `@` list, is attached: its
/// path goes in quoted, or it would end at the space.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_picked_file_with_a_space_in_its_name_is_attached() {
    let tui = TestTui::start(vec![text("All done.")]).await;
    let project = tui.driver.project.path();
    std::fs::write(project.join("my notes.md"), "PAPAYA-42\n").unwrap();
    tui.run(async |driver: Driver| {
        driver.type_keys("why @my no");
        driver.wait_for_screen("my notes.md").await;
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("why @\"my notes.md\"").await;
        driver.press(KeyCode::Enter);
        let sent = driver.model_call(1).await;
        assert!(sent.contains("PAPAYA-42"), "{sent}");
        driver.wait_for_screen("All done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// A folder with a space in its name, picked from the `@` list, is listed
/// into: typing on after its closing quote finds the files in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_folder_with_a_space_in_its_name_is_listed_into() {
    let tui = TestTui::start(vec![text("All done.")]).await;
    let project = tui.driver.project.path();
    std::fs::create_dir(project.join("my dir")).unwrap();
    std::fs::write(project.join("my dir/notes.md"), "PAPAYA-42\n").unwrap();
    tui.run(async |driver: Driver| {
        driver.type_keys("why @my di");
        // The search may list `my dir/notes.md` first: Enter takes the row
        // that is selected.
        driver
            .wait_for_screen_that(
                |screen| {
                    screen.lines().any(|row| {
                        row.trim_start().starts_with("› my dir/") && !row.contains("notes.md")
                    })
                },
                "select the folder",
            )
            .await;
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("why @\"my dir/\"").await;
        driver.type_keys("no");
        driver.wait_for_screen("why @\"my dir/\"no").await;
        driver.wait_for_screen("my dir/notes.md").await;
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("why @\"my dir/notes.md\"").await;
        driver.press(KeyCode::Enter);
        let sent = driver.model_call(1).await;
        assert!(sent.contains("PAPAYA-42"), "{sent}");
        driver.wait_for_screen("All done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}
