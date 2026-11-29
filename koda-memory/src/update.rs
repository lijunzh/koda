//! One writer for a notes file: lock, read, change, publish whole.
//!
//! A notes file has many writers: two `MemoryWrite` calls of one approved
//! batch run at once, and so do other sessions, sub-agents, the server's
//! `session/memory/add` and other Koda processes. Read, change, write with
//! no lock loses one writer's note to another's, and a write in place that a
//! crash cuts short leaves half a file. So every write goes through
//! [`update`]:
//!
//! 1. **Lock.** An exclusive OS advisory lock on `<file>.lock` beside the
//!    notes file, held from before the read until after the publish. The
//!    lock is on a file of its own because the notes file is replaced by a
//!    rename: a lock on it would stay with the old file. Each call opens the
//!    lock file itself and the lock belongs to that open file, so two
//!    writers in one process exclude each other as two processes do. The
//!    lock file is never removed; it stays empty.
//! 2. **Wait, but not forever.** [`LOCK_WAIT`] for another writer to finish,
//!    then an error that names the file.
//! 3. **Publish.** The new text goes to `<file>.tmp` in the same folder, is
//!    flushed to disk, and is renamed over the notes file, so a crash leaves
//!    the old file or the new one, never part of one. A temp file a crash
//!    left is removed by the next writer; nothing reads it as notes.
//!
//! The locking is the pattern of `koda-state`'s `writer_lock.rs` and the
//! TUI's input history, both after Codex.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

/// How long a writer waits for another to finish: the session database's
/// busy timeout. A write is a few milliseconds, so a longer wait means a
/// Koda process stopped while holding the lock.
pub(crate) const LOCK_WAIT: Duration = Duration::from_millis(5_000);

/// How often a waiting writer tries the lock again.
const LOCK_POLL: Duration = Duration::from_millis(20);

/// Replace the text of the file at `path` with `change(its current text)`,
/// an empty string when there is no file yet. No other writer that goes
/// through here reads or writes the file between this call's read and its
/// publish. Fails, leaving the file as it was, when the lock isn't free
/// within `wait`.
///
/// Blocks on the lock and on disk: call it off the async runtime's threads.
pub(crate) fn update(
    path: &Path,
    wait: Duration,
    change: impl FnOnce(&str) -> String,
) -> Result<()> {
    // A notes file that is a symlink keeps being one: the file it points to
    // is the one replaced, as a write in place would have written it.
    let path = &std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let _lock = lock(path, wait)?;

    let (current, permissions) = match std::fs::read_to_string(path) {
        Ok(text) => (text, Some(std::fs::metadata(path)?.permissions())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (String::new(), None),
        Err(e) => return Err(e).with_context(|| format!("couldn't read {}", path.display())),
    };
    let text = change(&current);

    let temp = sibling(path, "tmp");
    let published = publish(path, &temp, &text, permissions);
    if published.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    published.with_context(|| format!("couldn't write {}", path.display()))
}

/// The file `<path>.<extension>` beside `path`: its lock or its temp file.
pub(crate) fn sibling(path: &Path, extension: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(extension);
    path.with_file_name(name)
}

/// Take the exclusive lock for the notes file at `path`, trying for `wait`.
/// Dropping the returned file releases it.
fn lock(path: &Path, wait: Duration) -> Result<File> {
    let lock_path = sibling(path, "lock");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("couldn't open the lock file {}", lock_path.display()))?;
    let deadline = Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(LOCK_POLL);
            }
            Err(TryLockError::WouldBlock) => bail!(
                "{} is locked by another Koda writer and stayed locked for {} ms; nothing \
                 was written. If no Koda is running, try again.",
                path.display(),
                wait.as_millis()
            ),
            Err(TryLockError::Error(e)) => {
                return Err(e).with_context(|| format!("couldn't lock {}", lock_path.display()));
            }
        }
    }
}

/// Write `text` to `temp`, flush it to disk and rename it over `path`.
/// `permissions` are the ones `path` has now, which the new file keeps; a
/// first write gets the defaults.
pub(crate) fn publish(
    path: &Path,
    temp: &Path,
    text: &str,
    permissions: Option<std::fs::Permissions>,
) -> std::io::Result<()> {
    // Whatever a crashed writer left there, a symlink included, goes first:
    // only the lock's holder writes this name, and `create_new` never
    // follows a link.
    match std::fs::remove_file(temp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut file = OpenOptions::new().write(true).create_new(true).open(temp)?;
    if let Some(permissions) = permissions {
        file.set_permissions(permissions)?;
    }
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(temp, path)?;
    // The rename is in the folder's own data: flush that too where the
    // platform lets a folder be opened. The file is already whole either way.
    #[cfg(unix)]
    if let Some(folder) = path.parent()
        && let Ok(folder) = File::open(folder)
    {
        let _ = folder.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tempfile::TempDir;

    /// A wait no test should reach: contention ends when the other writers
    /// do, however slow the machine.
    const PATIENT: Duration = Duration::from_secs(50);

    fn add_line(path: &Path, wait: Duration, line: &str) -> Result<()> {
        update(path, wait, |text| format!("{text}{line}\n"))
    }

    /// Every writer's change is in the file afterwards, and a reader never
    /// sees part of a write: the file is always some whole number of lines.
    #[test]
    fn writers_at_once_lose_nothing_and_a_reader_never_sees_half_a_file() {
        const WRITERS: usize = 8;
        const EACH: usize = 12;
        let dir = TempDir::new().unwrap();
        let path = Arc::new(dir.path().join("MEMORY.md"));
        // Long lines, so a write in place would be seen part-way.
        let line =
            |writer: usize, n: usize| format!("writer {writer} line {n} {}", "x".repeat(4096));

        let done = Arc::new(AtomicBool::new(false));
        let reader = {
            let (path, done) = (Arc::clone(&path), Arc::clone(&done));
            std::thread::spawn(move || {
                let mut reads = 0usize;
                while !done.load(Ordering::Relaxed) {
                    let Ok(text) = std::fs::read_to_string(&*path) else {
                        continue;
                    };
                    reads += 1;
                    assert!(
                        text.is_empty() || text.ends_with('\n'),
                        "a reader saw a file cut short: {} bytes",
                        text.len()
                    );
                    for seen in text.lines() {
                        assert!(
                            seen.starts_with("writer ") && seen.len() > 4096,
                            "a reader saw part of a line: {} bytes",
                            seen.len()
                        );
                    }
                }
                reads
            })
        };
        let writers: Vec<_> = (0..WRITERS)
            .map(|writer| {
                let path = Arc::clone(&path);
                std::thread::spawn(move || {
                    for n in 0..EACH {
                        add_line(&path, PATIENT, &line(writer, n)).unwrap();
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        done.store(true, Ordering::Relaxed);
        reader.join().unwrap();

        let text = std::fs::read_to_string(&*path).unwrap();
        assert_eq!(text.lines().count(), WRITERS * EACH);
        for writer in 0..WRITERS {
            for n in 0..EACH {
                let expected = line(writer, n);
                assert!(
                    text.lines().any(|seen| seen == expected),
                    "writer {writer}'s line {n} was lost"
                );
            }
        }
        assert!(!sibling(&path, "tmp").exists(), "the temp file is gone");
    }

    /// The wait for the lock ends: the error names the file and says why,
    /// nothing is written, and the change isn't run. Once the holder lets
    /// go, the same write goes through.
    #[test]
    fn a_writer_gives_up_with_the_files_name_when_the_lock_stays_held() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("MEMORY.md");
        std::fs::write(&path, "kept\n").unwrap();
        let path = path.canonicalize().unwrap();

        // Another writer, in this process or another: its own open lock file.
        let holder = File::create(sibling(&path, "lock")).unwrap();
        holder.lock().unwrap();

        let mut ran = false;
        let err = update(&path, Duration::from_millis(100), |text| {
            ran = true;
            format!("{text}never\n")
        })
        .unwrap_err()
        .to_string();
        assert!(err.contains(&path.display().to_string()), "{err}");
        assert!(err.contains("locked by another Koda writer"), "{err}");
        assert!(err.contains("100 ms"), "{err}");
        assert!(!ran, "the change must not run without the lock");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept\n");

        drop(holder);
        add_line(&path, PATIENT, "written").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept\nwritten\n");
    }

    /// What a crashed writer left at the temp name, a link to another file
    /// included, is removed, never written through and never published.
    #[test]
    fn a_temp_file_left_by_a_crash_is_removed_and_never_published() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("MEMORY.md");
        std::fs::write(&path, "kept\n").unwrap();
        let temp = sibling(&path, "tmp");

        std::fs::write(&temp, "half a wri").unwrap();
        add_line(&path, PATIENT, "next").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept\nnext\n");
        assert!(!temp.exists());

        #[cfg(unix)]
        {
            let elsewhere = dir.path().join("elsewhere");
            std::fs::write(&elsewhere, "untouched").unwrap();
            std::os::unix::fs::symlink(&elsewhere, &temp).unwrap();
            add_line(&path, PATIENT, "last").unwrap();
            assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "untouched");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                "kept\nnext\nlast\n"
            );
            assert!(!path.is_symlink());
        }
    }

    /// The published file keeps the mode the notes file had, and a notes
    /// file that is a symlink stays one, with the new text in its target:
    /// both as the write in place before left them.
    #[cfg(unix)]
    #[test]
    fn the_new_file_keeps_the_old_ones_mode_and_a_symlink_stays_one() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("real.md");
        std::fs::write(&target, "kept\n").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join("MEMORY.md");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        add_line(&link, PATIENT, "next").unwrap();

        assert!(link.is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "kept\nnext\n");
        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{mode:o}");
    }
}
