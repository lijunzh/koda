//! `fs/*`, as Codex's app-server serves them
//! (`app-server/src/request_processors/fs_processor.rs`, `86581fdabe`): the
//! client's own file operations, as the user, outside the sandbox (Codex
//! passes no sandbox to them). Paths are absolute.

use base64::Engine as _;
use koda_protocol::fs::{
    FsGetMetadataParams, FsGetMetadataResponse, FsReadDirectoryEntry, FsReadDirectoryParams,
    FsReadDirectoryResponse, FsReadFileParams, FsReadFileResponse, FsWriteFileParams,
    FsWriteFileResponse,
};
use koda_protocol::rpc::{ErrorObject, codes};
use std::path::{Path, PathBuf};

fn absolute(path: &str) -> Result<PathBuf, ErrorObject> {
    let path = Path::new(path);
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Err(ErrorObject::new(
            codes::INVALID_PARAMS,
            "the path must be absolute",
        ))
    }
}

fn io(path: &Path, e: std::io::Error) -> ErrorObject {
    ErrorObject::new(codes::INTERNAL_ERROR, format!("{}: {e}", path.display()))
}

pub(crate) async fn read_file(params: FsReadFileParams) -> Result<FsReadFileResponse, ErrorObject> {
    let path = absolute(&params.path)?;
    let bytes = tokio::fs::read(&path).await.map_err(|e| io(&path, e))?;
    Ok(FsReadFileResponse {
        data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
    })
}

pub(crate) async fn write_file(
    params: FsWriteFileParams,
) -> Result<FsWriteFileResponse, ErrorObject> {
    let path = absolute(&params.path)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&params.data_base64)
        .map_err(|e| {
            ErrorObject::new(
                codes::INVALID_PARAMS,
                format!("fs/writeFile requires valid base64 dataBase64: {e}"),
            )
        })?;
    tokio::fs::write(&path, bytes)
        .await
        .map_err(|e| io(&path, e))?;
    Ok(FsWriteFileResponse {})
}

pub(crate) async fn read_directory(
    params: FsReadDirectoryParams,
) -> Result<FsReadDirectoryResponse, ErrorObject> {
    let path = absolute(&params.path)?;
    let mut read = tokio::fs::read_dir(&path).await.map_err(|e| io(&path, e))?;
    let mut entries = Vec::new();
    while let Some(entry) = read.next_entry().await.map_err(|e| io(&path, e))? {
        // What a link leads to, as Codex's "resolves to".
        let kind = tokio::fs::metadata(entry.path()).await.ok();
        entries.push(FsReadDirectoryEntry {
            file_name: entry.file_name().to_string_lossy().into_owned(),
            is_directory: kind.as_ref().is_some_and(|m| m.is_dir()),
            is_file: kind.as_ref().is_some_and(|m| m.is_file()),
        });
    }
    Ok(FsReadDirectoryResponse { entries })
}

fn millis(time: std::io::Result<std::time::SystemTime>) -> i64 {
    time.ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}

pub(crate) async fn get_metadata(
    params: FsGetMetadataParams,
) -> Result<FsGetMetadataResponse, ErrorObject> {
    let path = absolute(&params.path)?;
    let link = tokio::fs::symlink_metadata(&path)
        .await
        .map_err(|e| io(&path, e))?;
    let target = tokio::fs::metadata(&path).await.ok();
    Ok(FsGetMetadataResponse {
        is_directory: target.as_ref().is_some_and(|m| m.is_dir()),
        is_file: target.as_ref().is_some_and(|m| m.is_file()),
        is_symlink: link.file_type().is_symlink(),
        created_at_ms: millis(link.created()),
        modified_at_ms: millis(link.modified()),
        size_bytes: target.as_ref().filter(|m| m.is_file()).map(|m| m.len()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn files_are_listed_read_written_and_described() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        let file = root.join("a.txt");
        let at = |p: &Path| p.display().to_string();
        write_file(FsWriteFileParams {
            path: at(&file),
            data_base64: base64::engine::general_purpose::STANDARD.encode("hello\n"),
        })
        .await
        .unwrap();
        let read = read_file(FsReadFileParams { path: at(&file) })
            .await
            .unwrap();
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(read.data_base64)
                .unwrap(),
            b"hello\n"
        );
        let mut listed = read_directory(FsReadDirectoryParams { path: at(&root) })
            .await
            .unwrap()
            .entries;
        listed.sort_by(|a, b| a.file_name.cmp(&b.file_name));
        assert_eq!(
            listed
                .iter()
                .map(|e| (e.file_name.as_str(), e.is_directory, e.is_file))
                .collect::<Vec<_>>(),
            [("a.txt", false, true), ("src", true, false)]
        );
        let meta = get_metadata(FsGetMetadataParams { path: at(&file) })
            .await
            .unwrap();
        assert!(meta.is_file && !meta.is_symlink);
        assert_eq!(meta.size_bytes, Some(6));
        assert!(
            read_file(FsReadFileParams {
                path: "relative.txt".into()
            })
            .await
            .is_err()
        );
    }
}
