//! `session/memory/read`, `session/memory/add` and `session/memory/write`: Koda's notes, which the
//! model reads every turn after the instruction files. They live under the
//! host's config directory, so a client reads and writes them through the
//! host, not the file system.

use std::path::{Path, PathBuf};

use koda_protocol::memory::{
    MemoryNote, MemoryScope, SessionMemoryAddResponse, SessionMemoryReadResponse,
    SessionMemoryWriteResponse,
};
use koda_protocol::rpc::ErrorObject;

use crate::session::{internal, invalid};

/// Where a scope's notes are, for a session in `project_root`, in the
/// host's folder `koda_home` (where its turns read them).
fn notes_path(
    koda_home: Option<&Path>,
    project_root: &Path,
    scope: MemoryScope,
) -> Result<PathBuf, ErrorObject> {
    let config = koda_home.ok_or_else(|| internal("no config directory for Koda's notes"))?;
    Ok(match scope {
        MemoryScope::Project => koda_core::memory::project_notes_path_in(config, project_root),
        MemoryScope::Global => koda_core::memory::global_notes_path_in(config),
    })
}

/// The project's notes, then the global ones.
pub(crate) fn read(
    koda_home: Option<&Path>,
    project_root: &Path,
) -> Result<SessionMemoryReadResponse, ErrorObject> {
    let mut notes = Vec::new();
    for scope in [MemoryScope::Project, MemoryScope::Global] {
        let path = notes_path(koda_home, project_root, scope)?;
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(internal(format!("couldn't read {}: {e}", path.display())));
            }
        };
        notes.push(MemoryNote {
            scope,
            path: path.display().to_string(),
            text,
        });
    }
    Ok(SessionMemoryReadResponse { notes })
}

/// Save `text` to a scope's notes, as `MemoryWrite` does.
///
/// Off the runtime's threads: the write waits for the notes file's lock,
/// seconds at worst, when another writer has it.
pub(crate) async fn add(
    koda_home: Option<&Path>,
    project_root: PathBuf,
    scope: MemoryScope,
    text: String,
) -> Result<SessionMemoryAddResponse, ErrorObject> {
    if text.trim().is_empty() {
        return Err(invalid("nothing to save: the text is blank"));
    }
    let path = notes_path(koda_home, &project_root, scope)?;
    // `notes_path` found the folder.
    let config = koda_home.map(Path::to_path_buf).unwrap_or_default();
    let saved = tokio::task::spawn_blocking(move || match scope {
        MemoryScope::Project => koda_core::memory::append_in(&config, &project_root, text.trim()),
        MemoryScope::Global => koda_core::memory::append_global_in(&config, text.trim()),
    })
    .await
    .map_err(|e| internal(format!("the notes writer stopped: {e}")))?;
    saved.map_err(|e| internal(format!("couldn't save to {}: {e:#}", path.display())))?;
    Ok(SessionMemoryAddResponse {
        path: path.display().to_string(),
    })
}

/// Replace a scope's notes with `text`, as a person edited them, through the
/// notes' one locked writer.
pub(crate) async fn write(
    koda_home: Option<&Path>,
    project_root: PathBuf,
    scope: MemoryScope,
    text: String,
) -> Result<SessionMemoryWriteResponse, ErrorObject> {
    let path = notes_path(koda_home, &project_root, scope)?;
    let target = path.clone();
    let saved =
        tokio::task::spawn_blocking(move || koda_core::memory::replace_notes(&target, &text))
            .await
            .map_err(|e| internal(format!("the notes writer stopped: {e}")))?;
    saved.map_err(|e| internal(format!("couldn't save {}: {e:#}", path.display())))?;
    Ok(SessionMemoryWriteResponse {
        path: path.display().to_string(),
    })
}
