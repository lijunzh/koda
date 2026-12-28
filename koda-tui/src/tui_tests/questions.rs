//! The model's question with choices, picked from a list.

use crossterm::event::KeyCode;
use koda_test_utils::network::ResponseTemplate;
use koda_test_utils::openai::{text, tool_calls};
use serde_json::json;

use super::{STOPPED, assert_stopped, esc};
use crate::test_tui::{BUSY_PROMPT, Driver, TestTui, input_box};

fn question() -> ResponseTemplate {
    let options = json!([
        {"label": "Red (Recommended)", "description": "I paint the door red."},
        {"label": "Blue", "description": "I paint the door blue."},
    ]);
    let arguments = json!({"question": "Which color?", "options": options});
    tool_calls(&[("call_1", "AskUser", arguments)])
}

/// The answer the model reads, for the keys a person presses.
async fn answer_after(keys: impl AsyncFnOnce(&Driver)) -> String {
    let tui = TestTui::start(vec![question(), text("All done.")]).await;
    let read = std::sync::Mutex::new(String::new());
    tui.run(async |driver: Driver| {
        driver.submit("paint the door").await;
        driver.wait_for_screen("Type something else").await;
        keys(&driver).await;
        let sent: serde_json::Value = serde_json::from_str(&driver.model_call(2).await).unwrap();
        let answer = sent["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
        *read.lock().unwrap() = answer;
        driver.wait_for_screen("All done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        assert!(!driver.screen().contains("Type something else"));
        driver
    })
    .await;
    read.into_inner().unwrap()
}

/// The list stands where the input box does, and a number answers with its
/// choice: the number alone told the model nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_number_answers_with_its_choice() {
    let answer = answer_after(async |driver: &Driver| {
        let screen = driver.screen();
        for row in [
            "  \u{276f} 1. Red (Recommended)",
            "       I paint the door red.",
            "    2. Blue",
            "Waiting for your answer",
        ] {
            assert!(screen.contains(row), "no {row:?}:\n{screen}");
        }
        assert!(!screen.contains("Answer:"), "{screen}");
        driver.press(KeyCode::Char('2'));
    })
    .await;
    assert!(answer.contains("Blue"), "{answer}");
}

/// Typing goes to the last row, and so does a paste, whole, however long.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn an_answer_can_be_typed_and_pasted() {
    let pasted = "a shade of green\n".repeat(40);
    let answer = answer_after(async |driver: &Driver| {
        driver.type_keys("no, ");
        driver.wait_for_screen("\u{276f} 3. no,").await;
        driver.paste(&pasted);
        driver.wait_for_screen("a shade of green").await;
        driver.press(KeyCode::Enter);
    })
    .await;
    assert!(answer.contains("no, a shade"), "{answer}");
    assert_eq!(answer.matches("a shade of green").count(), 40, "{answer}");
}

/// A message begun before the question came is no part of the answer, and is
/// still there after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_message_begun_before_the_question_stays() {
    use super::{go, wait_for_go};
    let wait = tool_calls(&[("call_0", "Bash", wait_for_go())]);
    let tui = TestTui::start(vec![wait, question(), text("All done.")]).await;
    tui.run(async |driver: Driver| {
        driver.submit("paint the door").await;
        driver.model_call(1).await;
        driver.wait_for_screen(BUSY_PROMPT).await;
        driver.type_keys("and the gate");
        driver.wait_for_screen("and the gate").await;
        go(&driver);
        driver.wait_for_screen("3. Type something else").await;
        driver.type_keys("green");
        driver.wait_for_screen("\u{276f} 3. green").await;
        driver.press(KeyCode::Enter);
        let sent = driver.model_call(3).await;
        assert!(sent.contains("\"green\""), "{sent}");
        assert!(!sent.contains("and the gate"), "{sent}");
        driver.wait_for_screen("All done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        let screen = driver.screen();
        assert!(input_box(&screen).ends_with("andthegate"), "{screen}");
        // Ctrl+D quits from an empty box.
        for _ in 0.."and the gate".len() {
            driver.press(KeyCode::Backspace);
        }
        driver.wait_for_screen("Type a message").await;
        driver
    })
    .await;
}

/// Esc on the list stops the turn, as on any question.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn esc_on_the_list_stops_the_turn() {
    let tui = TestTui::start(vec![question(), text("All done.")]).await;
    tui.run(async |driver: Driver| {
        driver.submit("paint the door").await;
        driver.wait_for_screen("Type something else").await;
        driver.stop_turn(esc()).await;
        let sent = assert_stopped(&driver, 1).await;
        assert!(sent.contains(STOPPED), "no word of the stop: {sent}");
        driver
    })
    .await;
}

/// A question without choices is answered in the input box; a long paste
/// there is the answer, not its marker.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_long_paste_answers_a_question_without_choices() {
    let ask = tool_calls(&[(
        "call_1",
        "AskUser",
        json!({"question": "What does the log say?"}),
    )]);
    let tui = TestTui::start(vec![ask, text("All done.")]).await;
    tui.run(async |driver: Driver| {
        driver.submit("find the error").await;
        driver.wait_for_screen("Type your answer").await;
        driver.paste(&"a line of the log\n".repeat(40));
        driver.wait_for_screen("a line of the log").await;
        driver.press(KeyCode::Enter);
        let sent = driver.model_call(2).await;
        assert_eq!(sent.matches("a line of the log").count(), 40, "{sent}");
        driver.wait_for_screen("All done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// The panel below the prompt gives its keys back when a question comes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn the_list_takes_the_keys_from_the_panel() {
    use super::{go, wait_for_go};
    let mut background = wait_for_go();
    background["background"] = json!(true);
    let calls = tool_calls(&[
        ("call_0", "Bash", background),
        (
            "call_1",
            "Bash",
            json!({"command": "while [ ! -e ask ]; do sleep 0.05; done"}),
        ),
    ]);
    let tui = TestTui::start(vec![calls, question(), text("All done.")]).await;
    tui.run(async |driver: Driver| {
        driver.submit("paint the door").await;
        driver.wait_for_screen("process:").await;
        driver.press(KeyCode::Down);
        driver.wait_for_screen("x to stop").await;
        std::fs::write(driver.project.path().join("ask"), "").unwrap();
        driver.wait_for_screen("Type something else").await;
        driver.press(KeyCode::Down);
        driver.wait_for_screen("\u{276f} 2. Blue").await;
        driver.press(KeyCode::Enter);
        let sent = driver.model_call(3).await;
        assert!(sent.contains("\"Blue\""), "{sent}");
        go(&driver);
        driver.wait_for_screen("All done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// Esc stops the turn with vim's keys on, too: the input box, in Insert mode
/// behind the list, doesn't take it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn esc_on_the_list_stops_the_turn_in_vim() {
    let server = koda_test_utils::openai::model(vec![question(), text("All done.")]).await;
    let config = "[tui]\nvim_mode_default = true\n";
    let tui = TestTui::start_with(server, tempfile::tempdir().unwrap(), config).await;
    tui.run(async |driver: Driver| {
        driver.wait_for_screen("VIM:Insert").await;
        driver.submit("paint the door").await;
        driver.wait_for_screen("Type something else").await;
        driver.stop_turn(esc()).await;
        assert_stopped(&driver, 1).await;
        driver
    })
    .await;
}

/// What the model reads after the person pressed `key` on the question whether
/// the thread may read a closed file.
async fn asked_for_a_closed_file(key: KeyCode) -> String {
    let project = tempfile::tempdir().unwrap();
    let family = project.path().join("family");
    std::fs::create_dir(&family).unwrap();
    std::fs::write(family.join("trip.md"), "May 4").unwrap();
    let config = format!("[folder_access]\n{family:?} = \"ask\"\n");
    let ask = json!({"paths": ["family/trip.md"], "reason": "It should have the date."});
    let replies = vec![
        tool_calls(&[("call_1", "RequestFolderAccess", ask)]),
        text("All done."),
    ];
    let server = koda_test_utils::openai::model(replies).await;
    let tui = TestTui::start_with(server, project, &config).await;
    let read = std::sync::Mutex::new(String::new());
    tui.run(async |driver: Driver| {
        driver.submit("when is the trip?").await;
        driver.wait_for_screen("Keep it closed").await;
        let screen = driver.screen();
        for row in [
            "  Let this thread read a closed file?",
            "  It should have the date.",
            "/family/trip.md",
            "    Goes to ",
            "  \u{276f} 1. Open it once, until this answer is done",
            "    2. Open it for this thread, until you close it",
            "    3. Keep it closed",
            "Only you can answer this",
        ] {
            assert!(screen.contains(row), "no {row:?}:\n{screen}");
        }
        assert!(!screen.contains("Type something else"), "{screen}");
        // A key that answers nothing.
        driver.press(KeyCode::Char('y'));
        driver.press(key);
        let sent: serde_json::Value = serde_json::from_str(&driver.model_call(2).await).unwrap();
        let answer = sent["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
        *read.lock().unwrap() = answer;
        driver.wait_for_screen("All done.").await;
        assert!(!driver.screen().contains("Keep it closed"));
        driver
    })
    .await;
    read.into_inner().unwrap()
}

/// The person opens a closed file to the thread, or keeps it closed: Esc does,
/// and the turn goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_closed_file_is_opened_by_the_person_alone() {
    for (key, told) in [
        (KeyCode::Enter, "until this turn ends"),
        (KeyCode::Char('2'), "until the thread closes"),
        (KeyCode::Char('3'), "keeps it closed"),
        (KeyCode::Esc, "keeps it closed"),
    ] {
        let answer = asked_for_a_closed_file(key).await;
        assert!(answer.contains(told), "{key:?}: {answer}");
    }
}

/// Koda asks before a thread first reads the calendar. A yes is for the thread, and
/// what was read shows as how much, not as the events.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn the_calendar_is_read_after_the_persons_yes() {
    let reader = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../koda-server/tests/fake-mac-reader.sh"
    );
    koda_config::runtime_env::set("KODA_MAC_READER", reader);
    let config = "[mac_apps.calendar]\nenabled = true\n\
                  calendars = [{ name = \"Home\" }]\n";
    let week = json!({
        "from": "2027-01-04", "to": "2027-01-10", "reason": "To see what is planned.",
    });
    for (key, reads) in [(KeyCode::Enter, true), (KeyCode::Esc, false)] {
        let replies = vec![
            tool_calls(&[("call_1", "ReadCalendar", week.clone())]),
            text("All done."),
        ];
        let server = koda_test_utils::openai::model(replies).await;
        let tui = TestTui::start_with(server, tempfile::tempdir().unwrap(), config).await;
        tui.run(async |driver: Driver| {
            driver.submit("what is on this week?").await;
            driver.wait_for_screen("Only you can answer this").await;
            let screen = driver.screen();
            for row in [
                "  Let Koda read your calendar?",
                "  To see what is planned.",
                "    Home",
                "    Stays on this Mac",
                "  \u{276f} 1. Allow in this thread",
                "    2. Allow in all threads",
                "    3. Don\u{2019}t allow in any thread",
                "       Turns Calendar off.",
                "read only \u{00b7} Esc not now",
            ] {
                assert!(screen.contains(row), "no {row:?}:\n{screen}");
            }
            driver.press(key);
            let sent = driver.model_call(2).await;
            assert_eq!(sent.contains("Dentist"), reads, "{sent}");
            driver.wait_for_screen("All done.").await;
            let screen = driver.screen();
            let told = screen.contains("2 events \u{00b7} Home, 2027-01-04 to 2027-01-10");
            assert_eq!(told, reads, "{screen}");
            assert!(!screen.contains("Dentist"), "{screen}");
            driver
        })
        .await;
    }
}
