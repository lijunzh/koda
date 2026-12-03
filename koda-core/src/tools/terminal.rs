//! A background command's terminal: what `WriteStdin` types into, as Codex's
//! `write_stdin` does with an `exec_command` session.
//!
//! A thread drains the terminal into the command's
//! [`BgOutput`](crate::tools::bg_output::BgOutput) for as long as the command
//! runs, as for any background command; there is no log file. Draining also
//! matters on its own: a command can't finish exiting while its terminal
//! holds output that nobody read.

use crate::tools::bg_output::BgOutput;
use std::io::Write as _;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex};

/// One background command's terminal.
pub struct Terminal {
    input: Mutex<std::fs::File>,
}

impl Terminal {
    /// Start draining `controller`, Koda's end of the command's terminal,
    /// into `output`.
    pub fn start(controller: OwnedFd, output: &Arc<BgOutput>) -> std::io::Result<Self> {
        let input = std::fs::File::from(controller.try_clone()?);
        output.drain(std::fs::File::from(controller))?;
        Ok(Self {
            input: Mutex::new(input),
        })
    }

    /// Type `text` into the terminal.
    pub fn write(&self, text: &[u8]) -> std::io::Result<()> {
        let mut input = self.input.lock().unwrap();
        input.write_all(text)?;
        input.flush()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::tools::bg_output::plain_text;
    use std::time::Duration;

    fn start(script: &str) -> (Terminal, Arc<BgOutput>, tokio::process::Child) {
        let pty = koda_sandbox::pty::open().unwrap();
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c").arg(script);
        koda_sandbox::pty::attach(&mut cmd, &pty.terminal).unwrap();
        let child = cmd.spawn().unwrap();
        drop(cmd);
        drop(pty.terminal);
        let output = BgOutput::new(1);
        let terminal = Terminal::start(pty.controller, &output).unwrap();
        (terminal, output, child)
    }

    /// Read until the output since the last read includes `text`, half a
    /// second at a time for up to 20 s: a busy runner can take longer than
    /// one read to start the shell. The text read, and whether the last read
    /// found the terminal closed.
    async fn read_until(output: &BgOutput, text: &str) -> (String, bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let mut bytes = Vec::new();
        loop {
            // Read waits the whole time unless the command closes the terminal.
            let read = output.read(Duration::from_millis(500)).await;
            bytes.extend_from_slice(&read.bytes);
            let seen = plain_text(&bytes);
            if seen.contains(text) {
                return (seen, read.closed);
            }
            assert!(
                !read.closed && std::time::Instant::now() < deadline,
                "never printed {text:?}: {seen:?}"
            );
        }
    }

    #[tokio::test]
    async fn typing_is_answered_and_the_whole_run_is_kept() {
        let (terminal, output, mut child) =
            start("printf 'Name? '; read name; echo \"Hello, $name\"");
        // The prompt is there before the answer is typed.
        let (first, closed) = read_until(&output, "Name? ").await;
        assert!(first.contains("Name? "));
        assert!(!closed);
        terminal.write(b"Ada\n").unwrap();
        let reply = output.read(Duration::from_secs(10)).await;
        assert!(reply.text().contains("Hello, Ada"));
        assert!(reply.closed, "the command exited, so the read ended early");
        assert!(child.wait().await.unwrap().success());
        let all = output.transcript();
        assert!(
            all.contains("Name? ") && all.contains("Hello, Ada"),
            "{all}"
        );
    }

    #[tokio::test]
    async fn a_read_returns_only_what_is_new() {
        let (terminal, output, mut child) = start("echo one; read x; echo two");
        // "one" has been read before Enter is typed, so the next read is new.
        assert!(read_until(&output, "one").await.0.contains("one"));
        terminal.write(b"\n").unwrap();
        let second = output.read(Duration::from_secs(10)).await.text();
        assert!(
            second.contains("two") && !second.contains("one"),
            "{second:?}"
        );
        child.wait().await.unwrap();
    }
}
