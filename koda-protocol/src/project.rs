//! Projects: threads that belong together, with a folder they start in and
//! instructions they all get. Codex's `project/*`, which it marks
//! experimental; the instructions are Koda's own.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What the threads of a project may do with a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum FolderAccess {
    /// As any folder, though it is closed to other projects.
    Open,
    /// Closed. The user can let a thread read in it now and then.
    Ask,
    /// Closed for good.
    Deny,
}

/// A folder of a project. Codex's `ProjectRoot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectRoot {
    /// Its absolute path.
    pub path: String,
}

/// A project. Codex's `Project`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    /// Its id.
    pub id: String,
    /// What it is called.
    pub name: String,
    /// What its threads are told, on top of the instruction files of the
    /// folder each works in. Koda's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Its folders, the main one first: the one a client starts its threads
    /// in.
    pub roots: Vec<ProjectRoot>,
    /// What clients keep with it, such as its icon and color. Koda reads
    /// none of it.
    pub metadata: BTreeMap<String, String>,
    /// Whether the models of threads outside the project may search and read
    /// its threads (`SearchThreads`, `ReadThread`). Koda's own; Claude's projects
    /// have such a setting, off by default as this is.
    #[serde(default)]
    pub open_to_others: bool,
    /// Which folders and files are open and closed to its threads, by absolute
    /// path, over the user's own list (`[folder_access]` in `config.toml`). It
    /// opens none that the user's list closes for good. Koda's own; Codex keeps
    /// such a list in a permission profile.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub folder_access: BTreeMap<String, FolderAccess>,
    /// When it was made, in Unix seconds.
    pub created_at: i64,
    /// When it last changed, in Unix seconds. A thread's turn isn't a change.
    pub updated_at: i64,
    /// When one of its threads that aren't archived was last written, in Unix
    /// seconds; absent when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recency_at: Option<i64>,
}

/// `project/list`: every project, in the user's order. Codex's, without its
/// pages and its other orders.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectListParams {}

/// The answer to `project/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectListResponse {
    /// The projects.
    pub data: Vec<Project>,
}

/// `project/read`: one project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectReadParams {
    /// The project.
    pub project_id: String,
}

/// The answer to `project/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectReadResponse {
    /// The project.
    pub project: Project,
}

/// `project/create`: make a project, last in the order. `project/changed`
/// follows. Without Codex's `idempotencyKey`: a client that asks twice makes
/// two.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectCreateParams {
    /// What it is called: up to 100 characters.
    pub name: String,
    /// What its threads are told: up to 32,768 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Its folders, the main one first: absolute paths to folders that exist.
    pub roots: Vec<ProjectRoot>,
    /// What the client keeps with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<BTreeMap<String, String>>,
    /// Whether other threads' models may read its threads; not, without it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub open_to_others: bool,
    /// Which folders are open and closed to its threads.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub folder_access: BTreeMap<String, FolderAccess>,
}

/// The answer to `project/create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCreateResponse {
    /// The project.
    pub project: Project,
}

/// `project/update`: change what is given. `project/changed` follows if
/// anything did change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectUpdateParams {
    /// The project.
    pub project_id: String,
    /// Another name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Other instructions; empty for none. A thread that is open keeps the
    /// ones it opened with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Other folders, in place of all it has. Its threads stay in theirs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roots: Option<Vec<ProjectRoot>>,
    /// What the client keeps with it, in place of all it kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<BTreeMap<String, String>>,
    /// Open its threads to other threads' models, or close them. It holds
    /// from their next call on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_to_others: Option<bool>,
    /// Which folders are open and closed to its threads, in place of all it
    /// said. It holds from their next call on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_access: Option<BTreeMap<String, FolderAccess>>,
}

/// The answer to `project/update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUpdateResponse {
    /// The project as it is now.
    pub project: Project,
}

/// `project/move`: change its place in the order. `project/changed` follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectMoveParams {
    /// The project.
    pub project_id: String,
    /// The project it goes before; without one, it goes last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_project_id: Option<String>,
}

/// The answer to `project/move`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMoveResponse {}

/// `project/delete`: remove a project. Its threads stay, in none.
/// `project/changed` follows, and `thread/project/updated` for each of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectDeleteParams {
    /// The project.
    pub project_id: String,
}

/// The answer to `project/delete`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDeleteResponse {}

/// What happened to a project. Codex's `ProjectChangeType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ProjectChangeType {
    /// It was made.
    Created,
    /// It, or its place in the order, changed.
    Updated,
    /// It was removed.
    Deleted,
}

/// `project/changed`: a project was made, changed or removed, for every
/// client. Codex's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectChangedNotification {
    /// The project.
    pub project_id: String,
    /// What happened.
    pub change_type: ProjectChangeType,
}

/// `thread/project/updated`: a thread was put in a project, or taken out of
/// one, for every client. Codex's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadProjectUpdatedNotification {
    /// The thread.
    pub thread_id: String,
    /// The project it is in now; `null` for none.
    #[serde(default)]
    pub project_id: Option<String>,
}
