//! Web pages: an address typed in the input box opens without asking.

use koda_test_utils::openai::{text, tool_calls};
use serde_json::{Value, json};

use super::{go, wait_for_go};
use crate::test_tui::{BUSY_PROMPT, Driver, TestTui};

/// The prompt and what is typed during a turn both go out marked as typed.
/// Without the mark each fetch would wait for an approval nobody gives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial]
async fn a_typed_address_opens_without_asking() {
    // `.invalid` never resolves, so nothing is fetched.
    let page = |host: &str| -> Value {
        json!({"url": format!("https://{host}.invalid/"), "prompt": "What?"})
    };
    let tui = TestTui::start(vec![
        tool_calls(&[("call_1", "WebFetch", page("prompt"))]),
        tool_calls(&[("call_2", "Bash", wait_for_go())]),
        tool_calls(&[("call_3", "WebFetch", page("steered"))]),
        text("All done."),
    ])
    .await;
    tui.run(async |driver: Driver| {
        driver.type_keys("read https://prompt.invalid");
        driver.press(crossterm::event::KeyCode::Enter);
        // The command runs: the first page didn't ask.
        driver.model_call(2).await;
        driver.wait_for_screen(BUSY_PROMPT).await;
        driver.type_keys("and https://steered.invalid");
        driver.press(crossterm::event::KeyCode::Enter);
        driver.wait_for_screen("and https://steered.invalid").await;
        go(&driver);
        driver.wait_for_screen("All done.").await;
        driver
    })
    .await;
}
