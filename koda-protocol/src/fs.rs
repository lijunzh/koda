//! `fs/*`: the client's own file operations on the host, as Codex's
//! (`app-server-protocol/src/protocol/v2/fs.rs`, read at `86581fdabe`):
//! the desktop app's Files pane lists a folder, reads a file and saves it.
//! As in Codex, they run as the user, outside the sandbox: they are the
//! person's edits, not the model's. Koda serves `fs/readDirectory`,
//! `fs/readFile`, `fs/writeFile`, `fs/getMetadata`, and `fs/watch` and
//! `fs/unwatch` with the `fs/changed` notification (read at `ae78265f08`);
//! not yet `fs/createDirectory`, `fs/remove` or `fs/copy`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `fs/readFile`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FsReadFileParams {
    /// The file, absolute.
    pub path: String,
}

/// The answer to `fs/readFile`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FsReadFileResponse {
    /// Its bytes, base64.
    pub data_base64: String,
}

/// `fs/writeFile`: replace a file's bytes, making it if it isn't there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FsWriteFileParams {
    /// The file, absolute.
    pub path: String,
    /// Its new bytes, base64.
    pub data_base64: String,
}

/// The answer to `fs/writeFile`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FsWriteFileResponse {}

/// `fs/readDirectory`: a folder's entries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FsReadDirectoryParams {
    /// The folder, absolute.
    pub path: String,
}

/// One entry of a folder.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FsReadDirectoryEntry {
    /// Its name, not a path.
    pub file_name: String,
    /// Whether it is, or leads to, a folder.
    pub is_directory: bool,
    /// Whether it is, or leads to, a regular file.
    pub is_file: bool,
}

/// The answer to `fs/readDirectory`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FsReadDirectoryResponse {
    pub entries: Vec<FsReadDirectoryEntry>,
}

/// `fs/getMetadata`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FsGetMetadataParams {
    /// The path, absolute.
    pub path: String,
}

/// The answer to `fs/getMetadata`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FsGetMetadataResponse {
    pub is_directory: bool,
    pub is_file: bool,
    /// Whether the path itself is a symbolic link.
    pub is_symlink: bool,
    /// When it was made, in Unix milliseconds; 0 when unknown.
    pub created_at_ms: i64,
    /// When it last changed, in Unix milliseconds; 0 when unknown.
    pub modified_at_ms: i64,
    /// Its size, for a regular file; null otherwise, as Codex's.
    #[serde(default)]
    pub size_bytes: Option<u64>,
}

/// `fs/watch`: tell this connection when a file, or a folder's entries,
/// change. Not recursive, as Codex's: a folder's watch covers what is
/// directly in it. Refused for a second watch with the same id, and for a path
/// whose folder doesn't exist. Watches end when the connection closes. They
/// need the shared server.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FsWatchParams {
    /// The client's name for the watch, for `fs/unwatch` and `fs/changed`;
    /// one connection's.
    pub watch_id: String,
    /// The file or folder, absolute.
    pub path: String,
}

/// The answer to `fs/watch`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FsWatchResponse {
    /// The path watched, as asked for.
    pub path: String,
}

/// `fs/unwatch`: stop a watch; no `fs/changed` for it comes after the answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FsUnwatchParams {
    pub watch_id: String,
}

/// The answer to `fs/unwatch`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FsUnwatchResponse {}

/// `fs/changed`: what changed under a watch, gathered over a moment (200 ms).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FsChangedNotification {
    pub watch_id: String,
    /// The paths that changed, absolute, in the spelling the watch asked
    /// for, sorted: the watched file, or entries directly in the folder.
    pub changed_paths: Vec<String>,
}
