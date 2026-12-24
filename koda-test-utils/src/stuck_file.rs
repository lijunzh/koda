//! A file that never lets its reader go, for a test that needs a turn that won't
//! stop.

use std::path::PathBuf;

/// A named pipe nobody writes to. Koda reads a file to show an edit of it before
/// it makes it, and a stop doesn't cut that read off, so a turn that edits this
/// one goes on for ever.
///
/// Dropping it lets the reader go, or the test's runtime would wait for it.
#[derive(Debug)]
pub struct StuckFile {
    path: PathBuf,
    /// Open from the first read on, so that the reader waits for more.
    writer: Option<std::fs::File>,
}

impl StuckFile {
    /// One at `path`.
    pub fn new(path: PathBuf) -> Self {
        let made = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(made.is_ok_and(|status| status.success()), "mkfifo failed");
        Self { path, writer: None }
    }

    /// Wait until it is read.
    pub async fn until_read(&mut self) {
        // Opening one end of a pipe waits for the other.
        let mut end = tokio::fs::OpenOptions::new();
        let writer = end.write(true).open(&self.path).await.unwrap();
        self.writer = Some(writer.into_std().await);
    }
}

impl Drop for StuckFile {
    fn drop(&mut self) {
        // No later read finds it. The one that waits ends as `writer` closes.
        let _ = std::fs::remove_file(&self.path);
    }
}
