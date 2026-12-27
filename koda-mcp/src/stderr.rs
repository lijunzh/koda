//! What a stdio MCP server writes to stderr: each line goes to Koda's log
//! with the server's name, and the last few are kept for when it fails, since
//! they often say why.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt as _, BufReader};

/// How many lines are kept.
const LINES: usize = 5;
/// The most of one line that is kept.
const LINE_CHARS: usize = 500;
/// The most of one line that is read at once. The rest of a longer one is
/// dropped: a key in it could be cut in two, and not be known as one.
const LINE_BYTES: u64 = 64 * 1024;
/// How long the last lines of a server that has just failed may take.
const SETTLE: Duration = Duration::from_millis(500);
/// Values shorter than this aren't taken out: `1` or `true` is no key, and
/// would take the text apart.
const SHORTEST_SECRET: usize = 8;

/// One server's stderr.
#[derive(Default)]
pub(crate) struct Stderr {
    server: String,
    /// What it was given in its environment by the config, any of which may be
    /// a key.
    given: Vec<String>,
    lines: Arc<Mutex<VecDeque<String>>>,
    reading: Option<tokio::task::JoinHandle<()>>,
}

impl Stderr {
    pub(crate) fn new(server: &str, given: Vec<String>) -> Self {
        // A private key has several lines, and is written in as many.
        let mut given: Vec<String> = given
            .iter()
            .flat_map(|value| value.lines())
            .filter(|value| value.len() >= SHORTEST_SECRET)
            .map(str::to_string)
            .collect();
        // The longest first: a user's name in an address with a password would
        // take it apart, and the password would stay.
        given.sort_by_key(|value| std::cmp::Reverse(value.len()));
        Self {
            server: server.to_string(),
            given,
            ..Self::default()
        }
    }

    /// Read `pipe` until the server closes it. It has to be read in any case: a
    /// server whose pipe is full waits.
    pub(crate) fn follow(&mut self, pipe: impl AsyncRead + Send + Unpin + 'static) {
        let (server, given) = (self.server.clone(), self.given.clone());
        let lines = Arc::clone(&self.lines);
        self.reading = Some(tokio::spawn(async move {
            let mut pipe = BufReader::new(pipe);
            let mut line = Vec::new();
            // Whether this is the rest of a line that was too long.
            let mut rest = false;
            while matches!(
                (&mut pipe)
                    .take(LINE_BYTES)
                    .read_until(b'\n', &mut line)
                    .await,
                Ok(1..)
            ) {
                let text = String::from_utf8_lossy(&line);
                let text = without_secrets(text.trim_end(), &given);
                let text: String = text.chars().take(LINE_CHARS).collect();
                let dropped = std::mem::replace(&mut rest, !line.ends_with(b"\n"));
                line.clear();
                if dropped {
                    continue;
                }
                if text.trim().is_empty() {
                    continue;
                }
                tracing::info!(%server, "MCP server: {text}");
                let mut lines = lines.lock().unwrap_or_else(|e| e.into_inner());
                if lines.len() == LINES {
                    lines.pop_front();
                }
                lines.push_back(text);
            }
        }));
    }

    /// Wait a moment for the last lines of a server that is gone.
    pub(crate) async fn settle(&mut self) {
        if let Some(reading) = &mut self.reading {
            let _ = tokio::time::timeout(SETTLE, reading).await;
        }
    }

    /// The last lines, in one.
    pub(crate) fn last_lines(&self) -> String {
        let lines = self.lines.lock().unwrap_or_else(|e| e.into_inner());
        lines
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" | ")
    }
}

fn without_secrets(text: &str, given: &[String]) -> String {
    let text = crate::manager::without_url_secrets(text);
    given
        .iter()
        .fold(text, |text, value| text.replace(value, "[secret]"))
}
