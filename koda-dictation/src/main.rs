//! Turns speech into text on this computer, for Koda's server, which starts
//! this program with the first dictation and ends it some time after the last.
//! See the README for how to call it and `lines.rs` for what it reads and
//! writes. It ends when its stdin does, so it can't outlive the server.
#![cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    allow(
        dead_code,
        reason = "Whisper runs on the GPU of Apple Silicon Macs alone"
    )
)]

mod dictation;
mod lines;
mod names;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod whisper;
mod work;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn main() -> std::process::ExitCode {
    use std::io::Write as _;

    let mut files = std::env::args().skip(1);
    let (Some(model), Some(detector), None) = (files.next(), files.next(), files.next()) else {
        eprintln!("usage: koda-dictation MODEL SPEECH_DETECTOR");
        return std::process::ExitCode::from(2);
    };
    let (to, from) = std::sync::mpsc::channel();
    let under = std::sync::Arc::new(work::Under::default());
    let listening = std::sync::Arc::clone(&under);
    // What is said while the model loads is kept for it.
    std::thread::spawn(move || {
        work::listen(std::io::stdin().lock(), &to, &listening);
        // The server is gone, or wants the memory back.
        end();
    });
    let mut whisper = match whisper::Whisper::load(&model, &detector) {
        Ok(whisper) => whisper,
        Err(why) => {
            eprintln!("koda-dictation: the model didn't load: {why}");
            return std::process::ExitCode::FAILURE;
        }
    };
    work::serve(&mut whisper, &from, &under, |said| {
        let line = serde_json::to_string(&said).expect("plain fields");
        let mut out = std::io::stdout().lock();
        if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
            end();
        }
    });
    end();
}

/// End at once. `exit` would first run whisper.cpp's own clean-up, which aborts
/// while a model is loaded: macOS then reports a crash.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn end() -> ! {
    // SAFETY: it only ends the process, and every line was flushed.
    unsafe { libc::_exit(0) }
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn main() -> std::process::ExitCode {
    eprintln!("koda-dictation runs on Apple Silicon Macs");
    std::process::ExitCode::FAILURE
}
