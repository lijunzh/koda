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
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use tokio::sync::oneshot;

/// Text to type, and where to say how it went.
type Typing = (Vec<u8>, oneshot::Sender<std::io::Result<()>>);

/// One background command's terminal.
pub struct Terminal {
    typing: mpsc::Sender<Typing>,
    /// Texts the program hasn't read all of yet.
    waiting: Arc<AtomicUsize>,
}

impl Terminal {
    /// Start draining `controller`, Koda's end of the command's terminal,
    /// into `output`.
    pub fn start(controller: OwnedFd, output: &Arc<BgOutput>) -> std::io::Result<Self> {
        let mut input = std::fs::File::from(controller.try_clone()?);
        output.drain(std::fs::File::from(controller))?;
        // A terminal holds only so much that its program hasn't read, and the
        // write then waits for as long as the program does something else. So
        // it is made on a thread of its own, one text after the other.
        let (typing, texts) = mpsc::channel::<Typing>();
        let waiting = Arc::new(AtomicUsize::new(0));
        let left = Arc::clone(&waiting);
        std::thread::Builder::new()
            .name("koda-terminal-input".into())
            .spawn(move || {
                for (text, done) in texts {
                    let typed = input.write_all(&text).and_then(|()| input.flush());
                    left.fetch_sub(1, Ordering::SeqCst);
                    let _ = done.send(typed);
                }
            })?;
        Ok(Self { typing, waiting })
    }

    /// Whether text typed before still waits for the program to read it.
    pub fn is_stuck(&self) -> bool {
        self.waiting.load(Ordering::SeqCst) > 0
    }

    /// Type `text` into the terminal. False when the program hadn't read enough
    /// of it `within` the time for all of it to go: the rest goes as it reads.
    pub async fn write(&self, text: &[u8], within: Duration) -> std::io::Result<bool> {
        let closed = || std::io::Error::from(std::io::ErrorKind::BrokenPipe);
        let (done, typed) = oneshot::channel();
        self.waiting.fetch_add(1, Ordering::SeqCst);
        self.typing
            .send((text.to_vec(), done))
            .map_err(|_| closed())?;
        match tokio::time::timeout(within, typed).await {
            Ok(typed) => typed.map_err(|_| closed())?.map(|()| true),
            Err(_) => Ok(false),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::tools::bg_output::plain_text;

    const SOON: Duration = Duration::from_secs(20);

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
        assert!(terminal.write(b"Ada\n", SOON).await.unwrap());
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
        assert!(terminal.write(b"\n", SOON).await.unwrap());
        let second = output.read(Duration::from_secs(10)).await.text();
        assert!(
            second.contains("two") && !second.contains("one"),
            "{second:?}"
        );
        child.wait().await.unwrap();
    }

    /// More than the terminal holds, for a program that isn't reading: the
    /// call comes back, and the program gets all of it once it reads, in order.
    #[tokio::test]
    async fn typing_does_not_wait_for_a_program_that_is_busy() {
        let folder = tempfile::tempdir().unwrap();
        let go = folder.path().join("go");
        let script = format!(
            "stty -icanon -echo; echo ready; while [ ! -e '{}' ]; do sleep 0.05; done; \
             head -c 200002 | tail -c 2",
            go.display()
        );
        let (terminal, output, mut child) = start(&script);
        read_until(&output, "ready").await;
        let long = vec![b'a'; 200_000];
        let soon = Duration::from_millis(200);
        assert!(!terminal.is_stuck());
        assert!(!terminal.write(&long, soon).await.unwrap());
        assert!(terminal.is_stuck());
        assert!(!terminal.write(b"ZQ", soon).await.unwrap());
        std::fs::write(&go, "").unwrap();
        assert!(read_until(&output, "ZQ").await.0.contains("ZQ"));
        // The writer may still be on its way back from the last write.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while terminal.is_stuck() {
            assert!(std::time::Instant::now() < deadline, "still stuck");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        child.wait().await.unwrap();
    }
}
