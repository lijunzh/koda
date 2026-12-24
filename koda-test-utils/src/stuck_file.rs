//! A file that never lets its reader go, for a test that needs a call nothing
//! ends.

use std::fs::OpenOptions;
use std::path::PathBuf;

/// A named pipe nobody writes to. A stop leaves an edit to end by itself, and
/// an `Edit` of this waits to read it for ever.
///
/// Dropping it lets the reader go, or the test's runtime would wait for it.
#[derive(Debug)]
pub struct StuckFile(PathBuf);

impl StuckFile {
    /// One at `path`.
    pub fn new(path: PathBuf) -> Self {
        let made = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(made.is_ok_and(|status| status.success()), "mkfifo failed");
        Self(path)
    }

    /// Give `text` to its first reader, once there is one.
    pub async fn answer_once(&self, text: &str) {
        tokio::fs::write(&self.0, text).await.unwrap();
    }
}

impl Drop for StuckFile {
    fn drop(&mut self) {
        // Opened both ways it waits for nobody, and a reader sees it close.
        let _ = OpenOptions::new().read(true).write(true).open(&self.0);
    }
}
