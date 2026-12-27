//! Messages from one thread to another that wait for it to be idle. Kept, so
//! that one the user sent isn't lost when Koda restarts meanwhile.

use anyhow::Result;
use sqlx::SqliteConnection;

use super::Database;
use crate::busy_retry::WriteQueryExt as _;

impl Database {
    /// Version 15: the messages that wait.
    pub(crate) async fn migrate_waiting_messages(conn: &mut SqliteConnection) -> Result<()> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS waiting_messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                thread_id TEXT NOT NULL,
                input TEXT NOT NULL,
                sent_at INTEGER NOT NULL
            )",
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Keep `input`, JSON, for thread `thread_id`, sent at `now` (Unix seconds).
    pub async fn keep_message(&self, thread_id: &str, input: &str, now: i64) -> Result<()> {
        sqlx::query("INSERT INTO waiting_messages (thread_id, input, sent_at) VALUES (?, ?, ?)")
            .bind(thread_id)
            .bind(input)
            .bind(now)
            .execute_write(&self.pool)
            .await?;
        Ok(())
    }

    /// The message that waits the longest for `thread_id`: its id and input.
    pub async fn next_message(&self, thread_id: &str) -> Result<Option<(i64, String)>> {
        let next = sqlx::query_as(
            "SELECT id, input FROM waiting_messages WHERE thread_id = ? ORDER BY id LIMIT 1",
        )
        .bind(thread_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(next)
    }

    /// The threads that messages wait for. Those sent before `since` (Unix
    /// seconds) are dropped: by then they would only surprise.
    pub async fn awaited_threads(&self, since: i64) -> Result<Vec<String>> {
        sqlx::query("DELETE FROM waiting_messages WHERE sent_at < ?")
            .bind(since)
            .execute_write(&self.pool)
            .await?;
        let threads: Vec<(String,)> =
            sqlx::query_as("SELECT DISTINCT thread_id FROM waiting_messages")
                .fetch_all(&self.pool)
                .await?;
        Ok(threads.into_iter().map(|(id,)| id).collect())
    }

    /// Message `id` waits no longer.
    pub async fn drop_message(&self, id: i64) -> Result<()> {
        sqlx::query("DELETE FROM waiting_messages WHERE id = ?")
            .bind(id)
            .execute_write(&self.pool)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread_store::ThreadStore as _;

    /// Messages wait in the order they were sent, until they are delivered, are
    /// too old or their thread is deleted.
    #[tokio::test]
    async fn messages_wait_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::init(dir.path()).await.unwrap();
        let a = db.create_thread("default", dir.path()).await.unwrap();
        let b = db.create_thread("default", dir.path()).await.unwrap();
        for (thread, input, at) in [
            (&a, "old", 1),
            (&a, "one", 10),
            (&a, "two", 11),
            (&b, "b", 12),
        ] {
            db.keep_message(thread, input, at).await.unwrap();
        }
        let mut awaited = db.awaited_threads(5).await.unwrap();
        awaited.sort();
        let mut both = vec![a.clone(), b.clone()];
        both.sort();
        assert_eq!(awaited, both);
        for expected in ["one", "two"] {
            let (id, input) = db.next_message(&a).await.unwrap().unwrap();
            assert_eq!(input, expected);
            db.drop_message(id).await.unwrap();
        }
        assert_eq!(db.next_message(&a).await.unwrap(), None);
        db.delete_thread(&b).await.unwrap();
        assert_eq!(db.awaited_threads(5).await.unwrap(), Vec::<String>::new());
    }
}
