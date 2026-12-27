//! Private folders: what a thread asks the user to open to it. Koda's own;
//! Codex's `item/permissions/requestApproval` asks for a permission profile, and
//! its answer is one, too.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What the user is asked to let one thread read, though it is closed to it: on
/// `item/toolCall/requestApproval`. `accept` opens it until the turn ends, and
/// `acceptForSession` until the thread closes. Only the user answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FolderAccessRequest {
    /// The files, or the one folder.
    pub paths: Vec<PrivatePath>,
    /// Why, in the model's words.
    pub reason: String,
    /// The model that will read it, by its id.
    pub model: String,
    /// That model's provider, by its id.
    pub model_provider: String,
    /// Whether that model runs on the user's own computer or network.
    pub local_model: bool,
}

/// A closed file or folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PrivatePath {
    /// Where it is: absolute, links resolved.
    pub path: String,
    /// What is there.
    pub kind: PrivatePathKind,
}

/// What a [`PrivatePath`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PrivatePathKind {
    /// A file.
    File,
    /// A folder, with all that is in it but what is closed by itself.
    Folder,
    /// Nothing.
    Missing,
}
