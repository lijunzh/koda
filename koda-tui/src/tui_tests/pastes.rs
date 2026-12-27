//! Pastes: where one lands among text typed just before it.

use std::time::Instant;

use koda_test_utils::openai::{text, tool_calls};

use crossterm::event::KeyCode;

use super::{ctrl, go, start_turn, wait_for_go};
use crate::test_tui::{BUSY_PROMPT, Driver, TestTui, input_box};

/// Put `typed` where fast typing leaves it for a moment: held as a possible
/// paste (the burst), not yet in the input box. Its clock isn't started, so
/// it stays held until something flushes it, however slow the runner.
fn hold(tui: &mut TestTui, typed: &str) {
    tui.ctx
        .paste_burst
        .begin_with_retro_grabbed(typed.to_string(), Instant::now());
}

/// A paste lands after text typed just before it, as text or as a marker.
/// The typed text was still held as a possible paste, and the paste went
/// into the box ahead of it: "why does " then a paste gave the marker first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_paste_lands_after_text_typed_just_before_it() {
    let mut tui = TestTui::start(vec![]).await;
    let large = "a line of the log\n".repeat(40);
    for (pasted, expected) in [
        ("this fail?", "why does this fail?"),
        (large.as_str(), "why does [Pasted text #1 +40 lines]"),
    ] {
        tui.ctx.textarea.set_text_clearing_elements("");
        hold(&mut tui, "why does ");
        tui.ctx.handle_idle_paste(pasted);
        assert_eq!(tui.ctx.textarea.text(), expected, "pasting {pasted:?}");
        assert!(
            !tui.ctx.paste_burst.is_active(),
            "a paste ends the burst before it"
        );
    }
}

/// iTerm2 and tmux paste lines ended by `\r`: they stay lines, and count as such.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn lines_pasted_with_carriage_returns_stay_lines() {
    let mut tui = TestTui::start(vec![]).await;
    for (pasted, expected) in [
        (
            "def f():\r    return 1\r\nf()",
            "def f():\n    return 1\nf()",
        ),
        ("a\rb\rc\rd\re", "[Pasted text #1 +5 lines]"),
    ] {
        tui.ctx.textarea.set_text_clearing_elements("");
        let paste = crossterm::event::Event::Paste(pasted.to_string());
        tui.ctx.handle_idle_event(paste).await.unwrap();
        assert_eq!(tui.ctx.textarea.text(), expected);
    }
}

/// Ctrl+R and Esc give a message back with the paste behind its marker.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_message_with_a_paste_comes_back_from_the_search() {
    let mut tui = TestTui::start(vec![]).await;
    tui.ctx.handle_idle_paste(&"a line\n".repeat(40));
    let draft = tui.ctx.textarea.text().to_string();
    let pastes = tui.ctx.pastes.list.clone();
    for last in [KeyCode::Esc, KeyCode::Enter] {
        tui.ctx.open_history_search();
        for code in [KeyCode::Char('x'), last] {
            let key = crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE);
            tui.ctx.handle_menu_key(key).await;
        }
        assert_eq!(tui.ctx.textarea.text(), draft, "{last:?}");
        assert_eq!(tui.ctx.pastes.list, pastes, "{last:?}");
    }
}

/// Text typed just as Koda starts a turn by itself is in the input box
/// during that turn, ahead of what is pasted then. The turn's keys and
/// pastes go straight into the box, and the held text stayed out of it
/// until the turn ended, then landed after them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn text_held_as_a_turn_starts_stays_ahead_of_a_paste_during_it() {
    // The turn runs a command that waits for the test's `go`, so it lasts
    // until the paste has been checked.
    let mut tui = TestTui::start(vec![
        tool_calls(&[("call_1", "Bash", wait_for_go())]),
        text("All done."),
    ])
    .await;
    // Koda starts a turn; its start hasn't been read when the text is typed.
    start_turn(&tui.ctx, "first prompt").await;
    tui.driver.model_call(1).await;
    hold(&mut tui, "held text ");

    tui.run(async |driver: Driver| {
        driver.wait_for_screen(BUSY_PROMPT).await;
        driver.paste("pasted");
        driver
            .wait_for_screen_that(
                |screen| input_box(screen).ends_with("heldtextpasted"),
                "show the held text, then the paste, in the input box",
            )
            .await;
        go(&driver);
        driver.wait_for_screen("All done.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        // Empty the box for the Ctrl+D that ends the run.
        driver.key(ctrl('u'));
        driver
            .wait_for_screen_that(|s| !input_box(s).contains("pasted"), "empty the box")
            .await;
        driver
    })
    .await;
}

/// A prompt recalled with `↑` is sent with its image again, one from an earlier
/// run says that the image is gone, and neither gets another prompt's image.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_recalled_prompt_brings_its_image() {
    // What the stub, which takes no images, is told in place of one.
    const IMAGE: &str = "An image was attached here";
    let image = || crate::input::ImageData {
        media_type: "image/png".into(),
        base64: "AA==".into(),
    };
    let mut tui = TestTui::start(vec![text("All done."); 5]).await;
    tui.ctx.attach_image(image());
    let driver = tui
        .run(async |driver: Driver| {
            driver.type_keys(" describe this");
            driver.press(KeyCode::Enter);
            driver.model_call(1).await;
            driver.wait_for_screen_without(BUSY_PROMPT).await;
            driver.press(KeyCode::Up);
            driver
                .wait_for_screen_that(
                    |screen| input_box(screen).contains("[Image#1]describethis"),
                    "bring the prompt back",
                )
                .await;
            driver.press(KeyCode::Enter);
            let sent = driver.model_call(2).await;
            assert_eq!(sent.matches(IMAGE).count(), 2, "{sent}");
            driver.wait_for_screen_without(BUSY_PROMPT).await;
            assert!(!driver.screen().contains("Sent without"));
            driver
        })
        .await;

    // Koda started again: the entry is there, and its image isn't. Another
    // image has its number.
    let mut tui = TestTui::start_again(driver, None).await;
    tui.ctx.attach_image(image());
    tui.run(async |driver: Driver| {
        driver.press(KeyCode::Enter);
        let sent = driver.model_call(3).await;
        assert_eq!(sent.matches(IMAGE).count(), 1, "{sent}");
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        for _ in 0..2 {
            driver.press(KeyCode::Up);
        }
        driver
            .wait_for_screen_that(
                |screen| input_box(screen).contains("[Image#1]describethis"),
                "bring the earlier run's prompt back",
            )
            .await;
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("Sent without [Image #1]").await;
        let sent = driver.model_call(4).await;
        assert_eq!(sent.matches(IMAGE).count(), 1, "{sent}");
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}

/// An image pasted and not sent isn't a recalled prompt's of an earlier run,
/// which has the same number, and the next one gets a number of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_recalled_prompt_takes_no_image_that_wasnt_sent() {
    let image = || crate::input::ImageData {
        media_type: "image/png".into(),
        base64: "AA==".into(),
    };
    let mut tui = TestTui::start(vec![]).await;
    let ctx = &mut tui.ctx;
    ctx.history.push("[Image #1] describe this".into());
    ctx.history_pastes.push(Vec::new());
    let entry = ctx.history.len() - 1;
    ctx.attach_image(image());
    assert_eq!(ctx.pasted_images[0].0, "[Image #1]");
    ctx.recall(entry);
    assert!(ctx.pasted_images.is_empty());
    ctx.image_count = 0;
    ctx.attach_image(image());
    assert_eq!(ctx.pasted_images[0].0, "[Image #2]");
}

/// `/rewind` puts a prompt back with the image it was sent with, one of an
/// earlier run too, and `/copy` counts only the replies that are left.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_rewind_keeps_the_prompts_image_and_drops_its_reply() {
    let mut tui = TestTui::start(vec![text("One."), text("Two.")]).await;
    tui.ctx.attach_image(crate::input::ImageData {
        media_type: "image/png".into(),
        base64: "AA==".into(),
    });
    let driver = tui
        .run(async |driver: Driver| {
            driver.submit_and_finish(" describe this", "One.").await;
            driver
        })
        .await;

    let last = crate::thread_id::Resume::Last;
    let tui = TestTui::start_again(driver, Some(last)).await;
    tui.run(async |driver: Driver| {
        driver.submit("/rewind 1").await;
        driver
            .wait_for_screen_that(
                |screen| input_box(screen).contains("[Image#1]describethis"),
                "put the prompt back",
            )
            .await;
        driver.type_keys("!");
        driver.press(KeyCode::Enter);
        let sent = driver.model_call(2).await;
        assert_eq!(sent.matches("An image was attached").count(), 1, "{sent}");
        driver.wait_for_screen("Two.").await;
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        assert!(!driver.screen().contains("Sent without"));
        // Asking for one too many says how many there are.
        driver.submit("/copy 2").await;
        driver.wait_for_screen("Only 1 response").await;
        driver
    })
    .await;
}

/// A long message scrolls in the lower half of the screen, with the cursor in
/// sight and the lines that aren't counted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_long_message_scrolls_with_the_cursor() {
    let mut tui = TestTui::start(vec![]).await;
    let lines: Vec<String> = (1..=45).map(|n| format!("line {n}")).collect();
    tui.ctx.textarea.insert_str(&lines.join("\n"));
    tui.ctx.draw().unwrap();
    // 30 rows: ten for the message.
    let screen = tui.driver.screen();
    assert!(screen.contains("\u{2191} 35 more"), "{screen}");
    assert!(screen.contains("line 45"), "{screen}");
    assert!(!screen.contains("line 35\n"), "{screen}");
    assert!(!screen.contains("\u{2193}"), "{screen}");

    // It moves only when the cursor leaves it.
    let at = tui.ctx.textarea.text().find("line 41").unwrap();
    tui.ctx.textarea.set_cursor(at);
    tui.ctx.draw().unwrap();
    let screen = tui.driver.screen();
    assert!(screen.contains("line 45"), "{screen}");

    tui.ctx.textarea.set_cursor(0);
    tui.ctx.draw().unwrap();
    let screen = tui.driver.screen();
    assert!(screen.contains("line 1\n"), "{screen}");
    assert!(screen.contains("\u{2193} 35 more"), "{screen}");
    assert!(!screen.contains("\u{2191} "), "{screen}");
}

/// The lines of a prompt stay lines in the conversation, as they are after
/// `/resume`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_prompt_of_two_lines_is_shown_on_two() {
    let mut tui = TestTui::start(vec![text("All done.")]).await;
    tui.ctx.textarea.insert_str("line one\nline two");
    tui.run(async |driver: Driver| {
        driver.press(KeyCode::Enter);
        driver.wait_for_screen("All done.").await;
        let screen = driver.screen();
        let rows: Vec<&str> = screen.lines().map(str::trim).collect();
        let first = rows.iter().position(|row| row.ends_with("> line one"));
        assert_eq!(
            rows[first.expect("the first line") + 1],
            "line two",
            "{screen}"
        );
        driver.wait_for_screen_without(BUSY_PROMPT).await;
        driver
    })
    .await;
}
