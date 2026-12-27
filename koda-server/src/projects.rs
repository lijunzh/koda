//! Projects, as clients see and change them (`project/*`): the store's rows
//! put on the wire, and a client's change checked before it is written.

use std::collections::BTreeMap;

use koda_core::tools::jobs::one_line;
use koda_protocol::project::{
    FolderAccess, Project, ProjectCreateParams, ProjectListResponse, ProjectRoot,
    ProjectUpdateParams,
};
use koda_protocol::rpc::ErrorObject;
use koda_state::db::Database;
use koda_state::db::projects::{self as store, NewProject, ProjectUpdate};

use crate::host::folder_named;
use crate::thread::{internal, invalid};

/// The longest name a project may have, in characters: a thread's.
const MAX_NAME: usize = 100;
/// The longest instructions, in characters: what Claude's app takes.
const MAX_INSTRUCTIONS: usize = 32_768;

/// `project/list`.
pub(crate) async fn list(db: &Database) -> Result<ProjectListResponse, ErrorObject> {
    let projects = db.list_projects().await.map_err(unread)?;
    Ok(ProjectListResponse {
        data: projects.into_iter().map(on_wire).collect(),
    })
}

/// Project `id`; refused when there is none.
pub(crate) async fn read(db: &Database, id: &str) -> Result<Project, ErrorObject> {
    let project = db.get_project(id).await.map_err(unread)?;
    project.map(on_wire).ok_or_else(|| no_project(id))
}

/// `project/create`.
pub(crate) async fn create(
    db: &Database,
    params: ProjectCreateParams,
) -> Result<Project, ErrorObject> {
    let new = NewProject {
        name: name(&params.name)?,
        instructions: match params.instructions {
            Some(text) => instructions(&text)?,
            None => None,
        },
        roots: roots(params.roots)?,
        metadata: params.metadata.unwrap_or_default(),
        open_to_others: params.open_to_others,
        folder_access: folder_access(params.folder_access)?,
    };
    let made = db.create_project(new, now()).await;
    made.map(on_wire)
        .map_err(|e| internal(format!("couldn't make the project: {e:#}")))
}

/// `project/update`: the project now, and whether anything changed.
pub(crate) async fn update(
    db: &Database,
    params: ProjectUpdateParams,
) -> Result<(Project, bool), ErrorObject> {
    let change = ProjectUpdate {
        name: params.name.as_deref().map(name).transpose()?,
        instructions: params
            .instructions
            .as_deref()
            .map(instructions)
            .transpose()?,
        roots: params.roots.map(roots).transpose()?,
        metadata: params.metadata,
        open_to_others: params.open_to_others,
        folder_access: params.folder_access.map(folder_access).transpose()?,
    };
    let updated = db.update_project(&params.project_id, change, now()).await;
    updated
        .map_err(|e| internal(format!("couldn't change the project: {e:#}")))?
        .map(|(project, changed)| (on_wire(project), changed))
        .ok_or_else(|| no_project(&params.project_id))
}

/// `project/move`: whether it changed the order.
pub(crate) async fn reorder(
    db: &Database,
    id: &str,
    before: Option<&str>,
) -> Result<bool, ErrorObject> {
    if let Some(before) = before {
        read(db, before).await?;
    }
    let moved = db.move_project(id, before).await;
    moved
        .map_err(|e| internal(format!("couldn't move the project: {e:#}")))?
        .ok_or_else(|| no_project(id))
}

/// `project/delete`: the threads that were in it.
pub(crate) async fn delete(db: &Database, id: &str) -> Result<Vec<String>, ErrorObject> {
    let deleted = db.delete_project(id).await;
    deleted
        .map_err(|e| internal(format!("couldn't remove the project: {e:#}")))?
        .ok_or_else(|| no_project(id))
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

fn no_project(id: &str) -> ErrorObject {
    invalid(format!("no project {id:?}"))
}

fn unread(e: anyhow::Error) -> ErrorObject {
    internal(format!("couldn't read the projects: {e:#}"))
}

/// A name on one line, if it may be one.
fn name(text: &str) -> Result<String, ErrorObject> {
    let name = one_line(text).trim().to_string();
    if name.is_empty() {
        return Err(invalid("a project's name can't be empty"));
    }
    within("a project's name", &name, MAX_NAME)?;
    Ok(name)
}

/// Instructions without the space around them; `None` when that is all.
fn instructions(text: &str) -> Result<Option<String>, ErrorObject> {
    let text = text.trim();
    within("a project's instructions", text, MAX_INSTRUCTIONS)?;
    Ok((!text.is_empty()).then(|| text.to_string()))
}

fn within(what: &str, text: &str, most: usize) -> Result<(), ErrorObject> {
    if text.chars().count() > most {
        return Err(invalid(format!(
            "{what} can have at most {most} characters"
        )));
    }
    Ok(())
}

/// Folders that exist, each once, as a thread's folder is kept.
fn roots(roots: Vec<ProjectRoot>) -> Result<Vec<String>, ErrorObject> {
    let mut folders = Vec::with_capacity(roots.len());
    for root in roots {
        let folder = folder_named("a project's folder", &root.path)?;
        let folder = folder.to_string_lossy().into_owned();
        if folders.contains(&folder) {
            return Err(invalid(format!("{folder} is in the project twice")));
        }
        folders.push(folder);
    }
    Ok(folders)
}

/// A list of folders as the store keeps it, if threads can be held to it.
fn folder_access(
    list: BTreeMap<String, FolderAccess>,
) -> Result<BTreeMap<String, String>, ErrorObject> {
    use koda_core::closed_folders as core;
    let word = |access: FolderAccess| match access {
        FolderAccess::Open => ("open", core::FolderAccess::Open),
        FolderAccess::Ask => ("ask", core::FolderAccess::Ask),
        FolderAccess::Deny => ("deny", core::FolderAccess::Deny),
    };
    let checked = list
        .iter()
        .map(|(path, access)| (path.clone(), word(*access).1));
    core::FolderRules::new(&BTreeMap::new(), &checked.collect())
        .map_err(|e| invalid(format!("{e:#}")))?;
    let kept = list
        .into_iter()
        .map(|(path, access)| (path, word(access).0.to_string()));
    Ok(kept.collect())
}

fn on_wire(project: store::Project) -> Project {
    let access = |word: &str| match word {
        "open" => FolderAccess::Open,
        "ask" => FolderAccess::Ask,
        _ => FolderAccess::Deny,
    };
    let made = project.project;
    Project {
        id: project.id,
        name: made.name,
        instructions: made.instructions,
        roots: made
            .roots
            .into_iter()
            .map(|path| ProjectRoot { path })
            .collect(),
        metadata: made.metadata,
        open_to_others: made.open_to_others,
        folder_access: made
            .folder_access
            .into_iter()
            .map(|(path, word)| (path, access(&word)))
            .collect(),
        created_at: project.created_at,
        updated_at: project.updated_at,
        recency_at: project.recency_at,
    }
}
