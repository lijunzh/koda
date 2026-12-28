//! How Koda opens its SQLite files.
//!
//! Each kind of stored data has a file of its own under
//! `<config>/db/`, as Codex keeps `state`, `logs` and others apart: a busy
//! or damaged log file can't slow down or harm the threads. They share how
//! they're opened, which this module holds as one spec per file, as Codex's
//! `RuntimeDbSpec` table does. A version in the file name lets a schema
//! change that can't migrate start a fresh file.

use anyhow::{Context, Result};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};
use std::path::{Path, PathBuf};

/// One of Koda's SQLite files.
#[derive(Debug, Clone, Copy)]
pub struct DbSpec {
    /// What it is called in errors.
    pub label: &'static str,
    /// Its file name under `<config>/db/`.
    pub filename: &'static str,
    /// The most connections its pool opens.
    pub max_connections: u32,
}

/// Threads: messages, turns, settings and keys ([`crate::db::Database`]).
pub const THREADS_DB: DbSpec = DbSpec {
    label: "thread database",
    filename: "koda.db",
    max_connections: 5,
};

/// Diagnostic logs ([`crate::log_db`]), Codex's `logs_2.sqlite`.
pub const LOGS_DB: DbSpec = DbSpec {
    label: "log database",
    filename: "logs_1.db",
    max_connections: 2,
};

/// Generated memory ([`crate::memories`]): what was extracted from past
/// threads, and the jobs that extract. Codex's `memories_v2_1.sqlite`.
pub const MEMORIES_DB: DbSpec = DbSpec {
    label: "memory database",
    filename: "memories_1.db",
    max_connections: 2,
};

impl DbSpec {
    /// Its path under the Koda config directory `config_dir`.
    pub fn path(self, config_dir: &Path) -> PathBuf {
        config_dir.join("db").join(self.filename)
    }

    /// Open it under `config_dir`, creating it and its directory if needed.
    /// Owner-only on Unix: threads hold keys and conversations, and logs
    /// can quote them.
    pub async fn open_in(self, config_dir: &Path) -> Result<SqlitePool> {
        let path = self.path(config_dir);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("Failed to create DB dir: {}", dir.display()))?;
        }
        let pool = self.open(&path).await?;
        restrict_permissions(&path);
        Ok(pool)
    }

    /// Open it in `folder`, which exists: beside another of Koda's files.
    /// Owner-only on Unix, as [`Self::open_in`] leaves it.
    pub(crate) async fn open_beside(self, folder: &Path) -> Result<SqlitePool> {
        let path = folder.join(self.filename);
        let pool = self.open(&path).await?;
        restrict_permissions(&path);
        Ok(pool)
    }

    /// Open it at `path`, as tests do.
    ///
    /// As Codex opens its state database (`codex-rs/state/src/sqlite/
    /// connection.rs`): settings stored in the file (WAL, incremental
    /// auto-vacuum) are set once, on one connection, when the file is new;
    /// every connection gets only the settings that are per connection.
    /// Setting `auto_vacuum` on every connection, as Koda did, writes the
    /// file's header each time, so opening a connection, even to read, took
    /// the write lock and failed when another process held it past the busy
    /// timeout. Opening is retried while SQLite is busy, as Codex retries it.
    pub async fn open(self, path: &Path) -> Result<SqlitePool> {
        // `filename` takes the path as it is. In a `sqlite:` URL a `%` or a `?`
        // in it has a meaning of its own.
        let options = SqliteConnectOptions::new()
            .filename(path)
            // NORMAL, as Codex opens its state database: with WAL, a commit
            // no longer waits for an fsync, only a checkpoint does, so the
            // write lock is held for the write and not the disk. FULL (sqlx's
            // default) held it through every fsync, and on a slow disk that
            // outlasted the busy timeout below: a sub-agent's first write
            // failed with "database is locked" on a starved macOS CI runner
            // (run 2510). The trade: a power loss can lose the last
            // commits, never corrupt the file; a crash of Koda loses nothing.
            .synchronous(sqlx::sqlite::SqliteSynchronous::Normal)
            .foreign_keys(true)
            // What is deleted is overwritten with zeros. SQLite otherwise
            // leaves the bytes where they were until something else is
            // written there. Not all of it goes this way: see
            // [`erase_deleted`].
            .pragma("secure_delete", "ON")
            // SQLite's temporary files, a whole copy of the database when it is
            // written anew among them, would go to the temporary folder, which
            // sandboxed commands read: with the saved API keys and every thread.
            .pragma("temp_store", "MEMORY")
            .create_if_missing(true)
            // Wait up to 5 s when another connection holds the write lock,
            // as Codex does; writes then retry twice more
            // ([`crate::busy_retry`]).
            .busy_timeout(std::time::Duration::from_millis(5000));
        let pool = crate::busy_retry::retry_sqlx(|| {
            SqlitePoolOptions::new()
                .max_connections(self.max_connections)
                .connect_with(options.clone())
        })
        .await
        .with_context(|| format!("Failed to open the {}: {}", self.label, path.display()))?;
        crate::busy_retry::retry_sqlx(|| initialize_file(&pool))
            .await
            .with_context(|| format!("Failed to set up the {}: {}", self.label, path.display()))?;
        Ok(pool)
    }
}

/// The settings a database file keeps: incremental auto-vacuum, which only a
/// file with no tables yet takes, and WAL. Each needs the write lock, so only
/// a file that lacks them is changed.
async fn initialize_file(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let mut conn = pool.acquire().await?;
    let empty: bool = sqlx::query_scalar("SELECT NOT EXISTS (SELECT 1 FROM sqlite_schema)")
        .fetch_one(&mut *conn)
        .await?;
    if empty {
        let mode: i64 = sqlx::query_scalar("PRAGMA auto_vacuum")
            .fetch_one(&mut *conn)
            .await?;
        if mode == 0 {
            sqlx::query("PRAGMA auto_vacuum = INCREMENTAL")
                .execute(&mut *conn)
                .await?;
        }
    }
    let journal: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&mut *conn)
        .await?;
    if journal != "wal" {
        sqlx::query("PRAGMA journal_mode = WAL")
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// More than the write-ahead log grows to with nobody reading, in bytes: SQLite
/// writes over it from the start again after some 4 MB.
const USUAL_LOG: u64 = 16 * 1024 * 1024;

/// The largest file that is written anew to erase what was deleted, in bytes:
/// that takes half a second then, holds up every other write, and needs as much
/// memory.
const COMPACTED: i64 = 128 * 1024 * 1024;

/// Erase from `pool`'s files what was just deleted.
///
/// `secure_delete` overwrites a row where it is, but SQLite moves rows within
/// their pages and leaves what was there before: about one deleted thread in ten
/// left a scrap of its text. So the file is written anew from what is in it.
/// Then the write-ahead log, which keeps earlier versions of its pages, is emptied
/// into it. Another connection that is reading can keep that from happening; it is
/// then left to the next time, and to the last connection that closes, which
/// removes the log. A larger file, or one on a disk without room for it, only gives
/// back its free pages.
///
/// A failure is logged: the deletion itself stands.
pub(crate) async fn erase_deleted(pool: &SqlitePool) {
    // First, too: a log that somebody read keeps its length after they are gone, and
    // a long one keeps the file from being written anew.
    let _ = empty_write_ahead_log(pool).await;
    if let Err(e) = crate::busy_retry::retry_sqlx(|| compact(pool)).await {
        tracing::warn!("couldn't write the database anew after a deletion: {e:#}");
    }
    match empty_write_ahead_log(pool).await {
        Ok(true) => {}
        Ok(false) => tracing::info!("the write-ahead log is in use, so it wasn't emptied"),
        Err(e) => tracing::warn!("couldn't empty the write-ahead log: {e:#}"),
    }
}

async fn compact(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let (size, file): (i64, String) = sqlx::query_as(
        "SELECT page_count * page_size, file
         FROM pragma_page_count, pragma_page_size, pragma_database_list WHERE name = 'main'",
    )
    .fetch_one(pool)
    .await?;
    let compact = match size <= COMPACTED && has_room(Path::new(&file), size.unsigned_abs()) {
        true => "VACUUM",
        false => "PRAGMA incremental_vacuum",
    };
    sqlx::query(compact).execute(pool).await.map(|_| ())
}

/// Whether `file`, of `size` bytes, can be written anew: the whole of it goes to its
/// log first, and a disk that fills up keeps Koda from opening it. A log that is longer than the file already, by more than
/// it ever is in use ([`USUAL_LOG`]), has somebody reading it, and would grow by as
/// much each time.
fn has_room(file: &Path, size: u64) -> bool {
    let log = file.with_file_name(match file.file_name() {
        Some(name) => format!("{}-wal", name.to_string_lossy()),
        None => return false,
    });
    let log = log.metadata().map_or(0, |log| log.len());
    let free = file.parent().and_then(free_space);
    log <= size + USUAL_LOG && free.is_some_and(|free| free / 3 >= size)
}

/// The bytes the user can still write in `folder`; `None` where that can't be told.
#[cfg(unix)]
fn free_space(folder: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt as _;
    let folder = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    // SAFETY: a struct of integers, for which zeros are a value.
    let mut disk: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a string that ends, and a struct to fill in, for the time of the call.
    let told = unsafe { libc::statvfs(folder.as_ptr(), &raw mut disk) } == 0;
    #[allow(
        clippy::unnecessary_cast,
        reason = "their types differ between systems"
    )]
    let free = (disk.f_bavail as u64).saturating_mul(disk.f_frsize as u64);
    told.then_some(free)
}

#[cfg(not(unix))]
fn free_space(_folder: &Path) -> Option<u64> {
    None
}

/// Whether the log could be emptied. It waits for readers only a moment, as it
/// holds the write lock meanwhile.
async fn empty_write_ahead_log(pool: &SqlitePool) -> Result<bool, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    // It never goes back to the pool, whose connections wait longer.
    conn.close_on_drop();
    sqlx::query("PRAGMA busy_timeout = 250")
        .execute(&mut *conn)
        .await?;
    let (busy, _, _): (i64, i64, i64) = sqlx::query_as("PRAGMA wal_checkpoint(TRUNCATE)")
        .fetch_one(&mut *conn)
        .await?;
    Ok(busy == 0)
}

/// Make `path` readable and writable by its owner only (#693).
fn restrict_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o600);
        if let Err(e) = std::fs::set_permissions(path, perms) {
            tracing::warn!("Failed to set 0600 on {}: {e}", path.display());
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WAL with synchronous NORMAL on every connection, as Codex opens its
    /// state database, so a commit holds the write lock only for the write.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn every_connection_is_wal_with_synchronous_normal() {
        let dir = tempfile::tempdir().unwrap();
        let pool = THREADS_DB.open(&dir.path().join("koda.db")).await.unwrap();
        for _ in 0..3 {
            let mut conn = pool.acquire().await.unwrap();
            let (mode,): (String,) = sqlx::query_as("PRAGMA journal_mode")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
            let (sync,): (i64,) = sqlx::query_as("PRAGMA synchronous")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
            assert_eq!(mode, "wal");
            assert_eq!(sync, 1, "1 is NORMAL, 2 FULL");
        }
        let (vacuum,): (i64,) = sqlx::query_as("PRAGMA auto_vacuum")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(vacuum, 2, "a new file is incremental");
    }

    /// The file is where `path` says, whatever characters the folder has: a
    /// `sqlite:` URL reads `%20` as a space and drops what follows a `?`.
    #[tokio::test]
    async fn a_folder_name_is_taken_as_it_is() {
        // Windows allows no `?` in a file name.
        let names: &[&str] = match cfg!(windows) {
            true => &["c%20d", "50%", "a#b"],
            false => &["c%20d", "50%", "a#b", "a?b", "a?mode=memory", "50% a?b#c"],
        };
        for name in names {
            let dir = tempfile::tempdir().unwrap();
            let config_dir = dir.path().join(name);
            let pool = THREADS_DB
                .open_in(&config_dir)
                .await
                .unwrap_or_else(|e| panic!("{name}: {e:#}"));
            sqlx::query("CREATE TABLE t (v INTEGER)")
                .execute(&pool)
                .await
                .unwrap();
            pool.close().await;
            assert!(THREADS_DB.path(&config_dir).is_file(), "{name}");
            let beside: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(beside, [*name], "nothing is left beside the folder");
        }
    }

    /// Opening the database writes nothing, so it doesn't wait for a writer
    /// in another process. It used to set `auto_vacuum` on every connection,
    /// which writes the file's header: an open behind a held write lock
    /// waited out the busy timeout and failed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn opening_takes_no_write_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("koda.db");
        let first = THREADS_DB.open(&path).await.unwrap();
        sqlx::query("CREATE TABLE t (v INTEGER)")
            .execute(&first)
            .await
            .unwrap();
        let mut held = first.begin_with("BEGIN IMMEDIATE").await.unwrap();
        sqlx::query("INSERT INTO t VALUES (1)")
            .execute(&mut *held)
            .await
            .unwrap();

        let started = std::time::Instant::now();
        let second = THREADS_DB.open(&path).await.unwrap();
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM t")
            .fetch_one(&second)
            .await
            .unwrap();
        assert_eq!(n, 0, "the held write isn't committed");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "opening waited {:?} for the write lock",
            started.elapsed()
        );
        held.rollback().await.unwrap();
    }

    /// A file is written anew only where there is room for it, and not on top of a
    /// log that somebody is reading.
    #[test]
    fn a_file_is_written_anew_only_with_room_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("koda.db");
        assert!(has_room(&file, 1000));
        assert!(!has_room(&file, u64::MAX / 4), "no disk is that large");
        let log = std::fs::File::create(dir.path().join("koda.db-wal")).unwrap();
        for (length, room) in [(USUAL_LOG, true), (USUAL_LOG + 2000, false)] {
            log.set_len(length).unwrap();
            assert_eq!(has_room(&file, 1000), room, "{length}");
        }
        assert!(!has_room(Path::new("/no such folder/koda.db"), 1));
    }
}
