//! The program with a real model, on a Mac that has one: CI doesn't, since it is
//! gigabytes large.
//!
//! ```bash
//! KODA_DICTATION_MODEL=ggml-large-v3.bin KODA_SPEECH_DETECTOR=ggml-silero-v6.2.1.bin \
//!   cargo nextest run -p koda-dictation --release --run-ignored only
//! ```
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Command, Stdio};

use base64::Engine as _;

/// `text` in one of the Mac's voices, as the program takes sound.
fn spoken(text: &str) -> Vec<u8> {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("said.wav");
    let said = Command::new("say")
        .args(["-v", "Samantha", "--data-format=LEI16@16000", "-o"])
        .arg(&file)
        .arg(text)
        .status()
        .unwrap();
    assert!(said.success());
    let wav = std::fs::read(file).unwrap();
    let data = wav.windows(4).position(|four| four == b"data").unwrap();
    wav[data + 8..].to_vec()
}

#[test]
#[ignore = "needs a model (see above)"]
fn turns_speech_into_text_and_silence_into_none_and_ends_without_a_crash() {
    let file = |name: &str| std::env::var_os(name).unwrap_or_else(|| panic!("set {name}"));
    let mut program = Command::new(env!("CARGO_BIN_EXE_koda-dictation"))
        .args([file("KODA_DICTATION_MODEL"), file("KODA_SPEECH_DETECTOR")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut to = program.stdin.take().unwrap();
    let mut from = BufReader::new(program.stdout.take().unwrap()).lines();
    let mut dictate = |id: u64, sound: &[u8]| {
        writeln!(to, r#"{{"type":"start","id":{id},"names":["Koda"]}}"#).unwrap();
        for piece in sound.chunks(3200) {
            let pcm = base64::prelude::BASE64_STANDARD.encode(piece);
            writeln!(to, r#"{{"type":"audio","id":{id},"pcm":"{pcm}"}}"#).unwrap();
        }
        writeln!(to, r#"{{"type":"finish","id":{id}}}"#).unwrap();
        let line = from.find(|line| line.as_ref().is_ok_and(|one| !one.contains("partial")));
        let said: serde_json::Value = serde_json::from_str(&line.unwrap().unwrap()).unwrap();
        assert_eq!((&said["type"], &said["id"]), (&"final".into(), &id.into()));
        said["text"].as_str().unwrap().to_owned()
    };

    let text = dictate(
        1,
        &spoken("Please open the settings page and close the second window."),
    );
    assert_eq!(
        text,
        "Please open the settings page and close the second window."
    );
    // Whisper alone writes "Thank you." here.
    assert_eq!(dictate(2, &[0; 8 * 32_000]), "");
    // Longer than Whisper reads at once: every line is there, in order.
    let lines = [
        "Open the green door before breakfast.",
        "The second letter came from a teacher in Norway.",
        "My brother keeps old clocks in the kitchen.",
        "Nobody has watered the tomatoes since Friday.",
        "A small boat crossed the river without a lamp.",
        "The baker sells warm bread until noon.",
        "Please carry the wooden chair into the garden.",
        "Snow covered the bridge for many days.",
        "The orchestra plays an old waltz tonight.",
        "She painted the ceiling yellow and blue.",
        "Two horses waited beside the empty station.",
        "And that was the very last sentence.",
    ];
    let said = dictate(3, &spoken(&lines.join(" ")));
    let bare = |text: &str| {
        text.to_lowercase()
            .replace(|c: char| !c.is_alphanumeric(), "")
    };
    assert_eq!(bare(&said), bare(&lines.concat()), "{said}");

    drop(to);
    assert!(program.wait().unwrap().success());
}
