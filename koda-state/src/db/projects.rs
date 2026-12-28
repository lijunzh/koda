//! Projects: a name, folders and instructions for threads that belong
//! together. Shaped as Codex's `projects` and `project_roots` tables, with
//! the instructions added.
//!
//! A thread names its project in its own row (`sessions.project_id`). Removing
//! a project empties that and leaves the thread.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use sqlx::SqliteConnection;

use super::Database;
use crate::busy_retry::PoolWriteExt as _;

/// A stored project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// Its id.
    pub id: String,
    /// What it is made of.
    pub project: NewProject,
    /// When it was made, in Unix seconds.
    pub created_at: i64,
    /// When it last changed, in Unix seconds.
    pub updated_at: i64,
    /// When one of its threads that aren't archived was last written, in Unix
    /// seconds.
    pub recency_at: Option<i64>,
}

/// What a project is made of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewProject {
    /// What it is called.
    pub name: String,
    /// What its threads are told.
    pub instructions: Option<String>,
    /// Its folders, the main one first.
    pub roots: Vec<String>,
    /// What clients keep with it.
    pub metadata: BTreeMap<String, String>,
    /// Whether the models of threads outside it may read its threads.
    pub open_to_others: bool,
    /// Which folders are open and closed to its threads: each path to `open`,
    /// `ask` or `deny`.
    pub folder_access: BTreeMap<String, String>,
}

/// A change to a project. What is `None` stays as it is.
#[derive(Debug, Clone, Default)]
pub struct ProjectUpdate {
    /// Another name.
    pub name: Option<String>,
    /// Other instructions, or none.
    pub instructions: Option<Option<String>>,
    /// Other folders.
    pub roots: Option<Vec<String>>,
    /// Other metadata.
    pub metadata: Option<BTreeMap<String, String>>,
    /// Open to the threads outside it, or closed.
    pub open_to_others: Option<bool>,
    /// Other folders open and closed.
    pub folder_access: Option<BTreeMap<String, String>>,
}

#[derive(sqlx::FromRow)]
struct ProjectRow {
    id: String,
    name: String,
    instructions: Option<String>,
    metadata: String,
    open_to_others: bool,
    folder_access: String,
    created_at: i64,
    updated_at: i64,
    recency_at: Option<i64>,
}

/// A query for [`ProjectRow`]s.
macro_rules! select_projects {
    ($rest:literal) => {
        concat!(
            "SELECT id, name, instructions, metadata, open_to_others, folder_access, \
               created_at, updated_at, \
               (SELECT MAX(CAST(strftime('%s', COALESCE(s.last_accessed_at, s.created_at)) \
                           AS INTEGER)) \
                  FROM sessions s \
                 WHERE s.project_id = projects.id AND s.archived_at IS NULL \
                   AND s.ephemeral = 0) AS recency_at \
             FROM projects ",
            $rest
        )
    };
}

/// `row` with its folders.
async fn read(conn: &mut SqliteConnection, row: ProjectRow) -> Result<Project> {
    let roots: Vec<(String,)> =
        sqlx::query_as("SELECT path FROM project_roots WHERE project_id = ? ORDER BY position")
            .bind(&row.id)
            .fetch_all(&mut *conn)
            .await?;
    Ok(Project {
        project: NewProject {
            name: row.name,
            instructions: row.instructions,
            roots: roots.into_iter().map(|(path,)| path).collect(),
            metadata: serde_json::from_str(&row.metadata)?,
            open_to_others: row.open_to_others,
            folder_access: serde_json::from_str(&row.folder_access)?,
        },
        id: row.id,
        created_at: row.created_at,
        updated_at: row.updated_at,
        recency_at: row.recency_at,
    })
}

async fn get(conn: &mut SqliteConnection, id: &str) -> Result<Option<Project>> {
    let row: Option<ProjectRow> = sqlx::query_as(select_projects!("WHERE id = ?"))
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(match row {
        Some(row) => Some(read(conn, row).await?),
        None => None,
    })
}

/// Give project `id` these folders in place of what it has.
async fn set_roots(conn: &mut SqliteConnection, id: &str, roots: &[String]) -> Result<()> {
    sqlx::query("DELETE FROM project_roots WHERE project_id = ?")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    for (position, path) in roots.iter().enumerate() {
        sqlx::query("INSERT INTO project_roots (project_id, position, path) VALUES (?, ?, ?)")
            .bind(id)
            .bind(position as i64)
            .bind(path)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

impl Database {
    /// Version 12: the projects' tables, and the project of a thread.
    pub(crate) async fn migrate_projects(conn: &mut SqliteConnection) -> Result<()> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS projects (
                id TEXT PRIMARY KEY NOT NULL,
                name TEXT NOT NULL,
                instructions TEXT,
                metadata TEXT NOT NULL DEFAULT '{}',
                position INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            )",
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS project_roots (
                project_id TEXT NOT NULL,
                position INTEGER NOT NULL,
                path TEXT NOT NULL,
                PRIMARY KEY (project_id, position)
            )",
        )
        .execute(&mut *conn)
        .await?;
        // Checked, like version 3's: a file whose version was lost may have
        // it already.
        let present: Option<(String,)> = sqlx::query_as(
            "SELECT name FROM pragma_table_info('sessions') WHERE name = 'project_id'",
        )
        .fetch_optional(&mut *conn)
        .await?;
        if present.is_none() {
            sqlx::query("ALTER TABLE sessions ADD COLUMN project_id TEXT")
                .execute(&mut *conn)
                .await?;
        }
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_sessions_project \
             ON sessions(project_id, last_accessed_at DESC) WHERE project_id IS NOT NULL",
        )
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Version 16: which folders are open and closed to a project's threads.
    /// `sessions.folder_rules` was read by 0.10.3 and 0.10.4 alone. It stays, or
    /// they couldn't open the database.
    pub(crate) async fn folder_access(conn: &mut SqliteConnection) -> Result<()> {
        for (table, column, add) in [
            (
                "projects",
                "folder_access",
                "ALTER TABLE projects ADD COLUMN folder_access TEXT NOT NULL DEFAULT '{}'",
            ),
            (
                "sessions",
                "folder_rules",
                "ALTER TABLE sessions ADD COLUMN folder_rules TEXT",
            ),
        ] {
            let present: Option<(String,)> =
                sqlx::query_as("SELECT name FROM pragma_table_info(?) WHERE name = ?")
                    .bind(table)
                    .bind(column)
                    .fetch_optional(&mut *conn)
                    .await?;
            if present.is_none() {
                sqlx::query(add).execute(&mut *conn).await?;
            }
        }
        Ok(())
    }

    /// Version 14: whether other threads may read a project's. The projects from
    /// before it are closed, as a new one is.
    pub(crate) async fn projects_open_to_others(conn: &mut SqliteConnection) -> Result<()> {
        let present: Option<(String,)> = sqlx::query_as(
            "SELECT name FROM pragma_table_info('projects') WHERE name = 'open_to_others'",
        )
        .fetch_optional(&mut *conn)
        .await?;
        if present.is_none() {
            sqlx::query(
                "ALTER TABLE projects ADD COLUMN open_to_others INTEGER NOT NULL DEFAULT 0",
            )
            .execute(&mut *conn)
            .await?;
        }
        Ok(())
    }

    /// Every project, in the user's order.
    pub async fn list_projects(&self) -> Result<Vec<Project>> {
        let mut tx = self.pool.begin().await?;
        let rows: Vec<ProjectRow> = sqlx::query_as(select_projects!("ORDER BY position, id"))
            .fetch_all(&mut *tx)
            .await?;
        let mut projects = Vec::with_capacity(rows.len());
        for row in rows {
            projects.push(read(&mut tx, row).await?);
        }
        Ok(projects)
    }

    /// Project `id`.
    pub async fn get_project(&self, id: &str) -> Result<Option<Project>> {
        let mut tx = self.pool.begin().await?;
        get(&mut tx, id).await
    }

    /// Make a project, last in the order, at `now` (Unix seconds).
    pub async fn create_project(&self, new: NewProject, now: i64) -> Result<Project> {
        let id = uuid::Uuid::new_v4().to_string();
        let mut tx = self.pool.begin_immediate().await?;
        sqlx::query(
            "INSERT INTO projects \
               (id, name, instructions, metadata, open_to_others, folder_access, position, \
                created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, (SELECT COALESCE(MAX(position) + 1, 0) FROM projects), ?, ?)",
        )
        .bind(&id)
        .bind(&new.name)
        .bind(&new.instructions)
        .bind(serde_json::to_string(&new.metadata)?)
        .bind(new.open_to_others)
        .bind(serde_json::to_string(&new.folder_access)?)
        .bind(now)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        set_roots(&mut tx, &id, &new.roots).await?;
        tx.commit().await?;
        Ok(Project {
            id,
            project: new,
            created_at: now,
            updated_at: now,
            recency_at: None,
        })
    }

    /// Change project `id` at `now`: the project as it is then, and whether
    /// anything changed. `None` when there is none.
    pub async fn update_project(
        &self,
        id: &str,
        change: ProjectUpdate,
        now: i64,
    ) -> Result<Option<(Project, bool)>> {
        let mut tx = self.pool.begin_immediate().await?;
        let Some(before) = get(&mut tx, id).await? else {
            return Ok(None);
        };
        let was = before.project.clone();
        let project = NewProject {
            name: change.name.unwrap_or(was.name),
            instructions: change.instructions.unwrap_or(was.instructions),
            roots: change.roots.unwrap_or(was.roots),
            metadata: change.metadata.unwrap_or(was.metadata),
            open_to_others: change.open_to_others.unwrap_or(was.open_to_others),
            folder_access: change.folder_access.unwrap_or(was.folder_access),
        };
        if project == before.project {
            return Ok(Some((before, false)));
        }
        sqlx::query(
            "UPDATE projects SET name = ?, instructions = ?, metadata = ?, open_to_others = ?, \
               folder_access = ?, updated_at = ? \
             WHERE id = ?",
        )
        .bind(&project.name)
        .bind(&project.instructions)
        .bind(serde_json::to_string(&project.metadata)?)
        .bind(project.open_to_others)
        .bind(serde_json::to_string(&project.folder_access)?)
        .bind(now)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        if project.roots != before.project.roots {
            set_roots(&mut tx, id, &project.roots).await?;
        }
        tx.commit().await?;
        let after = Project {
            project,
            updated_at: now,
            ..before
        };
        Ok(Some((after, true)))
    }

    /// Put project `id` before project `before`, or last: whether that changed
    /// the order. `None` when there is no project `id`; an error when there is
    /// no `before`.
    pub async fn move_project(&self, id: &str, before: Option<&str>) -> Result<Option<bool>> {
        let mut tx = self.pool.begin_immediate().await?;
        let order: Vec<(String,)> = sqlx::query_as("SELECT id FROM projects ORDER BY position, id")
            .fetch_all(&mut *tx)
            .await?;
        let order: Vec<String> = order.into_iter().map(|(id,)| id).collect();
        if !order.iter().any(|other| other == id) {
            return Ok(None);
        }
        let mut moved: Vec<&str> = order
            .iter()
            .map(String::as_str)
            .filter(|other| *other != id)
            .collect();
        let at = match before {
            // Before itself is where it is.
            Some(before) if before == id => return Ok(Some(false)),
            Some(before) => match moved.iter().position(|other| *other == before) {
                Some(at) => at,
                None => bail!("no project {before:?}"),
            },
            None => moved.len(),
        };
        moved.insert(at, id);
        if moved == order {
            return Ok(Some(false));
        }
        for (position, id) in moved.into_iter().enumerate() {
            sqlx::query("UPDATE projects SET position = ? WHERE id = ?")
                .bind(position as i64)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(Some(true))
    }

    /// Remove project `id`: the threads that were in it, which stay. `None`
    /// when there is none.
    pub async fn delete_project(&self, id: &str) -> Result<Option<Vec<String>>> {
        let mut tx = self.pool.begin_immediate().await?;
        let removed = sqlx::query("DELETE FROM projects WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        if removed.rows_affected() == 0 {
            return Ok(None);
        }
        sqlx::query("DELETE FROM project_roots WHERE project_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        let threads: Vec<(String,)> = sqlx::query_as(
            "UPDATE sessions SET project_id = NULL WHERE project_id = ? RETURNING id",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(threads.into_iter().map(|(id,)| id).collect()))
    }

    /// Put thread `thread_id` in a project, or in none: whether that changed
    /// it. An error when there is no such project, or no such thread.
    pub async fn set_thread_project(
        &self,
        thread_id: &str,
        project_id: Option<&str>,
    ) -> Result<bool> {
        let mut tx = self.pool.begin_immediate().await?;
        if let Some(id) = project_id
            && get(&mut tx, id).await?.is_none()
        {
            bail!("no project {id:?}");
        }
        let was: Option<(Option<String>,)> =
            sqlx::query_as("SELECT project_id FROM sessions WHERE id = ?")
                .bind(thread_id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((was,)) = was else {
            bail!("no thread {thread_id:?}");
        };
        if was.as_deref() == project_id {
            return Ok(false);
        }
        sqlx::query("UPDATE sessions SET project_id = ? WHERE id = ?")
            .bind(project_id)
            .bind(thread_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread_store::{ThreadOrigin, ThreadStore as _};

    async fn db() -> (Database, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        (Database::init(dir.path()).await.unwrap(), dir)
    }

    fn named(name: &str) -> NewProject {
        NewProject {
            name: name.into(),
            instructions: Some("Be brief.".into()),
            roots: vec!["/work/b".into(), "/work/a".into()],
            metadata: BTreeMap::from([("icon".into(), "leaf".into())]),
            open_to_others: false,
            folder_access: BTreeMap::new(),
        }
    }

    async fn names(db: &Database) -> Vec<String> {
        let projects = db.list_projects().await.unwrap();
        projects.into_iter().map(|p| p.project.name).collect()
    }

    /// What is made is read back, folders in their order, and a change keeps
    /// what it doesn't name.
    #[tokio::test]
    async fn a_project_is_kept_and_changed() {
        let (db, _dir) = db().await;
        let made = db.create_project(named("One"), 5).await.unwrap();
        assert_eq!(made.project, named("One"));
        assert_eq!(db.get_project(&made.id).await.unwrap(), Some(made.clone()));

        let change = ProjectUpdate {
            instructions: Some(None),
            roots: Some(vec!["/work/c".into()]),
            open_to_others: Some(true),
            ..Default::default()
        };
        let (changed, did) = db
            .update_project(&made.id, change.clone(), 9)
            .await
            .unwrap()
            .unwrap();
        assert!(did);
        assert_eq!((changed.created_at, changed.updated_at), (5, 9));
        assert_eq!(
            changed.project,
            NewProject {
                instructions: None,
                roots: vec!["/work/c".into()],
                open_to_others: true,
                ..named("One")
            }
        );
        assert_eq!(
            db.get_project(&made.id).await.unwrap(),
            Some(changed.clone())
        );
        let again = db.update_project(&made.id, change, 12).await.unwrap();
        assert_eq!(again, Some((changed, false)), "the same again is no change");
        let none = db.update_project("none", ProjectUpdate::default(), 1).await;
        assert_eq!(none.unwrap(), None);
    }

    #[tokio::test]
    async fn projects_keep_the_users_order() {
        let (db, _dir) = db().await;
        let mut ids = Vec::new();
        for name in ["One", "Two", "Three"] {
            ids.push(db.create_project(named(name), 1).await.unwrap().id);
        }
        let [one, two, three] = &ids[..] else {
            unreachable!()
        };
        for (id, before, changes, order) in [
            (three, Some(one), true, ["Three", "One", "Two"]),
            (three, Some(one), false, ["Three", "One", "Two"]),
            (three, None, true, ["One", "Two", "Three"]),
            (three, None, false, ["One", "Two", "Three"]),
            (one, Some(one), false, ["One", "Two", "Three"]),
            (one, Some(three), true, ["Two", "One", "Three"]),
        ] {
            let moved = db.move_project(id, before.map(String::as_str)).await;
            assert_eq!(moved.unwrap(), Some(changes), "{id} before {before:?}");
            assert_eq!(names(&db).await, order, "{id} before {before:?}");
        }
        assert_eq!(db.move_project("none", None).await.unwrap(), None);
        let missing = db.move_project(two, Some("none")).await.unwrap_err();
        assert!(missing.to_string().contains("no project"), "{missing}");
        db.delete_project(two).await.unwrap().unwrap();
        db.create_project(named("Four"), 1).await.unwrap();
        assert_eq!(names(&db).await, ["One", "Three", "Four"]);
    }

    /// A thread starts in a project, is moved, copied with it, and outlives it.
    #[tokio::test]
    async fn a_project_has_threads_that_outlive_it() {
        let (db, dir) = db().await;
        let one = db.create_project(named("One"), 1).await.unwrap().id;
        let two = db.create_project(named("Two"), 1).await.unwrap().id;
        let start = async |project: Option<&str>| {
            let origin = ThreadOrigin {
                project_id: project.map(str::to_string),
                ..Default::default()
            };
            let made = db.create_thread_from("default", dir.path(), &origin).await;
            made.unwrap()
        };
        let project_of = async |thread: &str| {
            let thread = db.get_thread(thread).await.unwrap().unwrap();
            thread.project_id
        };
        let thread = start(Some(&one)).await;
        assert_eq!(project_of(&thread).await.as_deref(), Some(&*one));
        let gone = start(Some("none")).await;
        assert_eq!(project_of(&gone).await, None, "a project that is gone");

        assert!(db.set_thread_project(&thread, Some(&two)).await.unwrap());
        assert!(!db.set_thread_project(&thread, Some(&two)).await.unwrap());
        for (thread, project, why) in [
            (&*thread, "none", "no project"),
            ("none", &*two, "no thread"),
        ] {
            let refused = db.set_thread_project(thread, Some(project)).await;
            let refused = refused.unwrap_err().to_string();
            assert!(refused.contains(why), "{refused}");
        }
        let copy = db
            .fork_thread(&thread, "a copy", dir.path(), &ThreadOrigin::default())
            .await
            .unwrap();
        assert_eq!(project_of(&copy).await.as_deref(), Some(&*two));

        let recency = async |id: &str| db.get_project(id).await.unwrap().unwrap().recency_at;
        assert!(recency(&two).await.is_some());
        assert_eq!(recency(&one).await, None, "it has no thread any more");
        for id in [&thread, &copy] {
            db.archive_thread(id).await.unwrap();
        }
        assert_eq!(recency(&two).await, None, "only archived ones");

        let mut left = db.delete_project(&two).await.unwrap().unwrap();
        left.sort();
        let mut both = [thread.clone(), copy];
        both.sort();
        assert_eq!(left, both);
        assert_eq!(project_of(&thread).await, None);
        assert_eq!(db.delete_project(&two).await.unwrap(), None);
    }
}
