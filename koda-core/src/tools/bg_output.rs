//! A background command's output, kept in memory as Codex's unified exec
//! keeps it (`core/src/unified_exec/process.rs`, `OutputBuffers`): no file.
//!
//! Two buffers, each Codex's head-and-tail buffer of
//! [`MAX_OUTPUT_BYTES`]: what
//! hasn't been read yet, which `WriteStdin` hands to the model, and the whole
//! run, whose end the exit notice quotes. Past the cap, each keeps its first
//! and last half and counts the bytes left out between them.
//!
//! Output arrives from Koda's end of a pipe or a terminal, never through a
//! path, so a sandboxed command can't point Koda at a file of its choosing.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

/// How much each buffer keeps: Codex's `UNIFIED_EXEC_OUTPUT_MAX_BYTES`.
pub const MAX_OUTPUT_BYTES: usize = 1024 * 1024;

/// Codex's `HeadTailBuffer` (`utils/head-tail-buffer`): the first half of
/// the budget, the latest half, and a count of what fell between.
#[derive(Debug, Default)]
struct HeadTail {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    omitted: usize,
}

impl HeadTail {
    const HEAD_BUDGET: usize = MAX_OUTPUT_BYTES / 2;
    const TAIL_BUDGET: usize = MAX_OUTPUT_BYTES - Self::HEAD_BUDGET;

    fn push(&mut self, chunk: &[u8]) {
        let room = Self::HEAD_BUDGET.saturating_sub(self.head.len());
        let (into_head, rest) = chunk.split_at(room.min(chunk.len()));
        self.head.extend_from_slice(into_head);
        let excess = (self.tail.len() + rest.len()).saturating_sub(Self::TAIL_BUDGET);
        self.omitted += excess;
        match excess.checked_sub(self.tail.len()) {
            // Old tail bytes go first.
            None => {
                self.tail.drain(..excess);
                self.tail.extend(rest);
            }
            // The chunk alone overflows the tail: keep its end.
            Some(skip) => {
                self.tail.clear();
                self.tail.extend(&rest[skip..]);
            }
        }
    }

    fn take(&mut self) -> Output {
        let mut head = std::mem::take(&mut self.head);
        let at = head.len();
        head.extend(std::mem::take(&mut self.tail));
        Output {
            bytes: head,
            omitted: std::mem::take(&mut self.omitted),
            omitted_at: at,
            closed: false,
        }
    }

    fn last_bytes(&self, most: usize) -> Vec<u8> {
        let from_tail: Vec<u8> = self
            .tail
            .iter()
            .skip(self.tail.len().saturating_sub(most))
            .copied()
            .collect();
        let need = most.saturating_sub(from_tail.len());
        let mut out = self.head[self.head.len().saturating_sub(need)..].to_vec();
        out.extend(from_tail);
        out
    }
}

/// What a read returned.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Output {
    /// The output since the last read: its first and last part when some was
    /// left out.
    pub bytes: Vec<u8>,
    /// Bytes left out between the first and last part, to stay in the cap.
    pub omitted: usize,
    /// Where in `bytes` they were left out.
    pub omitted_at: usize,
    /// The command closed its end: it, and all it started, exited.
    pub closed: bool,
}

impl Output {
    /// The output as text for the model, with Codex's marker where bytes were
    /// left out ([`plain_text`]).
    pub fn text(&self) -> String {
        if self.omitted == 0 {
            return plain_text(&self.bytes);
        }
        let (head, tail) = self.bytes.split_at(self.omitted_at.min(self.bytes.len()));
        format!(
            "{}\n... {} bytes omitted ...\n{}",
            plain_text(head),
            self.omitted,
            plain_text(tail)
        )
    }
}

#[derive(Default)]
struct State {
    unread: HeadTail,
    all: HeadTail,
    /// Ends still open: a pipe or terminal Koda reads from.
    open: usize,
}

/// One background command's output.
#[derive(Default)]
pub struct BgOutput {
    state: Mutex<State>,
    changed: Notify,
}

impl BgOutput {
    /// Output that `ends` pipes or terminals will write to; closed once they
    /// all are.
    pub fn new(ends: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                open: ends,
                ..State::default()
            }),
            changed: Notify::new(),
        })
    }

    /// Append what the command printed.
    pub fn push(&self, bytes: &[u8]) {
        let mut state = self.state.lock().unwrap();
        state.unread.push(bytes);
        state.all.push(bytes);
        drop(state);
        self.changed.notify_waiters();
    }

    /// Append what the command printed and the model has already been given,
    /// in the result of the call it was started by: `WriteStdin` leaves it out.
    pub fn push_seen(&self, bytes: &[u8]) {
        self.state.lock().unwrap().all.push(bytes);
    }

    /// One end has closed.
    pub fn end(&self) {
        let mut state = self.state.lock().unwrap();
        state.open = state.open.saturating_sub(1);
        drop(state);
        self.changed.notify_waiters();
    }

    /// Whether every end has closed: the command, and all it started, exited.
    pub fn closed(&self) -> bool {
        self.state.lock().unwrap().open == 0
    }

    /// Read `reader`, Koda's end of a pipe or terminal, into this output on a
    /// thread of its own until the command's end closes. Reading also matters
    /// on its own: a command blocks once a pipe it writes to is full.
    pub fn drain(
        self: &Arc<Self>,
        mut reader: impl std::io::Read + Send + 'static,
    ) -> std::io::Result<()> {
        let output = Arc::clone(self);
        std::thread::Builder::new()
            .name("koda-bg-output".into())
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        // EOF, or EIO from a terminal (Linux): the end is closed.
                        Ok(0) => break,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                        Ok(n) => output.push(&buf[..n]),
                    }
                }
                output.end();
            })?;
        Ok(())
    }

    /// [`Self::drain`] for a pipe the runtime already reads: a foreground
    /// command's, once it goes on in the background.
    pub fn drain_pipe(
        self: &Arc<Self>,
        mut pipe: impl tokio::io::AsyncRead + Unpin + Send + 'static,
    ) {
        use tokio::io::AsyncReadExt as _;
        let output = Arc::clone(self);
        tokio::spawn(async move {
            let mut buf = [0u8; 8192];
            loop {
                match pipe.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => output.push(&buf[..n]),
                }
            }
            output.end();
        });
    }

    /// Take the output not yet read, without waiting.
    pub fn take(&self) -> Output {
        let mut state = self.state.lock().unwrap();
        Output {
            closed: state.open == 0,
            ..state.unread.take()
        }
    }

    /// Wait `wait`, or until the command closes its end, then take the output
    /// not yet read.
    pub async fn read(&self, wait: Duration) -> Output {
        self.wait(wait).await;
        self.take()
    }

    /// Wait `wait`, or until the command closes its end.
    pub async fn wait(&self, wait: Duration) {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let changed = self.changed.notified();
            if self.closed() {
                break;
            }
            if tokio::time::timeout_at(deadline, changed).await.is_err() {
                break;
            }
        }
    }

    /// The last `lines` lines of everything it printed, from at most its
    /// last `bytes` bytes, as plain text; empty when it printed nothing.
    pub fn last_lines(&self, lines: usize, bytes: usize) -> String {
        let state = self.state.lock().unwrap();
        let retained = state.all.head.len() + state.all.tail.len();
        let raw = state.all.last_bytes(bytes);
        drop(state);
        let text = plain_text(&raw);
        // A cut start is a partial line; leave it out.
        let text = if raw.len() < retained {
            text.split_once('\n').map_or("", |(_, rest)| rest)
        } else {
            &text
        };
        let all: Vec<&str> = text.trim_end().lines().collect();
        all[all.len().saturating_sub(lines)..].join("\n")
    }

    /// The end of everything it printed, from at most its last `bytes`
    /// bytes, as plain text, and whether anything before that is left out.
    /// Reading it takes nothing from what `WriteStdin` hands to the model.
    pub fn tail(&self, bytes: usize) -> (String, bool) {
        let state = self.state.lock().unwrap();
        let printed = state.all.head.len() + state.all.omitted + state.all.tail.len();
        let raw = state.all.last_bytes(bytes);
        drop(state);
        let cut = raw.len() < printed;
        // A cut can fall inside a character: leave the rest of it out.
        let rest_of_one = raw.iter().take_while(|b| cut && **b & 0xC0 == 0x80);
        let text = plain_text(&raw[rest_of_one.count()..]);
        match text.split_once('\n') {
            // A cut start is a partial line; leave it out, unless it is all there is.
            Some((_, rest)) if cut && !rest.is_empty() => (rest.to_string(), true),
            _ => (text, cut),
        }
    }

    /// Everything kept of what it printed, with the marker where bytes were
    /// left out: for tests and failure messages.
    pub fn transcript(&self) -> String {
        let state = self.state.lock().unwrap();
        let mut copy = HeadTail {
            head: state.all.head.clone(),
            tail: state.all.tail.clone(),
            omitted: state.all.omitted,
        };
        drop(state);
        copy.take().text()
    }
}

/// `bytes` as text for the model: terminal escape sequences (colours, cursor
/// moves, titles) removed, and line ends as `\n`. A `\r` that rewrites a line
/// (a progress bar) keeps only what was written last on it.
pub fn plain_text(bytes: &[u8]) -> String {
    static ESCAPES: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        // CSI (`ESC [ … final`), OSC (`ESC ] … BEL` or `ESC ] … ESC \`), and
        // the two-byte ones (`ESC =`, `ESC (B`).
        regex::Regex::new(r"\x1b\[[0-9;?<=>!]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(\x07|\x1b\\)|\x1b[()][0-9A-Za-z]|\x1b[=>78DEHMc]")
            .unwrap()
    });
    let text = String::from_utf8_lossy(bytes);
    let text = ESCAPES.replace_all(&text, "");
    text.replace("\r\n", "\n")
        .split('\n')
        .map(|line| {
            line.rsplit('\r')
                .find(|part| !part.is_empty())
                .unwrap_or("")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_drops_escapes_and_rewritten_lines() {
        let raw = b"\x1b[1;32mok\x1b[0m\r\n\x1b]0;title\x07>>> \r\n10%\r50%\r100%\r\ndone";
        assert_eq!(plain_text(raw), "ok\n>>> \n100%\ndone");
    }

    #[test]
    fn past_the_cap_the_first_and_last_halves_are_kept() {
        let output = BgOutput::new(1);
        let half = MAX_OUTPUT_BYTES / 2;
        output.push(&vec![b'a'; half]);
        output.push(&[b'b'; 100]);
        output.push(&vec![b'c'; half]);
        let read = output.take();
        assert_eq!(read.bytes.len(), MAX_OUTPUT_BYTES);
        assert_eq!(read.omitted, 100, "the b's fell between");
        assert_eq!(read.omitted_at, half);
        assert!(read.bytes[..half].iter().all(|b| *b == b'a'));
        assert!(read.bytes[half..].iter().all(|b| *b == b'c'));
        assert!(read.text().contains("\n... 100 bytes omitted ...\n"));
        assert_eq!(output.take(), Output::default(), "taken once");
    }

    #[test]
    fn one_chunk_larger_than_the_tail_keeps_its_end() {
        let output = BgOutput::new(1);
        let mut chunk = vec![b'x'; MAX_OUTPUT_BYTES * 2];
        *chunk.last_mut().unwrap() = b'!';
        output.push(&chunk);
        let read = output.take();
        assert_eq!(read.bytes.len(), MAX_OUTPUT_BYTES);
        assert_eq!(read.omitted, MAX_OUTPUT_BYTES);
        assert_eq!(read.bytes.last(), Some(&b'!'));
    }

    #[test]
    fn the_last_lines_come_from_the_whole_run_not_what_is_unread() {
        let output = BgOutput::new(1);
        let lines: String = (1..=30).map(|n| format!("line {n}\n")).collect();
        output.push(lines.as_bytes());
        let _ = output.take();
        let last = output.last_lines(20, 4_096);
        assert!(
            last.starts_with("line 11\n") && last.ends_with("line 30"),
            "{last}"
        );
        // A cut start is a partial line and is left out.
        assert_eq!(output.last_lines(20, 10), "line 30");
        assert_eq!(BgOutput::new(1).last_lines(20, 4_096), "");
    }

    #[test]
    fn the_tail_says_what_it_leaves_out_and_leaves_the_unread_alone() {
        let output = BgOutput::new(1);
        assert_eq!(output.tail(100), (String::new(), false));
        output.push(b"one\ntwo\nthree\n");
        // (at most, what is read, whether the start is left out)
        for (bytes, text, cut) in [
            (100, "one\ntwo\nthree\n", false),
            (8, "three\n", true),
            (3, "ee\n", true),
        ] {
            assert_eq!(output.tail(bytes), (text.to_string(), cut), "{bytes}");
        }
        assert_eq!(output.take().bytes, b"one\ntwo\nthree\n", "still unread");
        let accents = BgOutput::new(1);
        accents.push("éé".as_bytes());
        assert_eq!(accents.tail(3), ("é".to_string(), true));
        // What the buffer itself dropped counts as left out.
        output.push(&vec![b'x'; MAX_OUTPUT_BYTES * 2]);
        assert!(output.tail(MAX_OUTPUT_BYTES * 4).1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_pipe_is_drained_until_it_closes() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        let output = BgOutput::new(1);
        output.drain(reader).unwrap();
        std::io::Write::write_all(&mut writer, b"hello\n").unwrap();
        assert!(!output.closed());
        drop(writer);
        let read = output.read(Duration::from_secs(10)).await;
        assert!(read.closed, "the read ended when the pipe closed");
        assert_eq!(read.text(), "hello\n");
        assert_eq!(output.transcript(), "hello\n");
    }
}
