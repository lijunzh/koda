//! Speech recognition on this computer, for a client's prompt box: whether it is
//! there, and the download of its model. Koda's own: Codex's dictation sends the
//! sound to OpenAI.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `dictation/read`: takes nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DictationReadParams {}

/// `dictation/model/download`: takes nothing. Goes on from what an earlier one that
/// failed left.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DictationModelDownloadParams {}

/// `dictation/model/cancel`: takes nothing. Stops the download and removes what
/// came.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DictationModelCancelParams {}

/// Speech recognition as it is now. `dictation/model/updated` has the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DictationResponse {
    /// Whether this Koda can turn speech into text at all: it runs on an Apple
    /// Silicon Mac and came with the program for it.
    pub supported: bool,
    /// The model, which isn't part of Koda.
    pub model: DictationModel,
}

/// The files that speech recognition needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DictationModel {
    /// Whether they are here.
    pub state: DictationModelState,
    /// How many of their bytes are here.
    pub downloaded_bytes: u64,
    /// How many there are.
    pub total_bytes: u64,
    /// Why the last download ended without them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<DictationModelError>,
}

/// Whether the model is here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DictationModelState {
    /// It isn't, or only a part of it.
    Missing,
    /// It is coming.
    Downloading,
    /// It is.
    Ready,
}

/// Why a download failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DictationModelError {
    /// The place it comes from couldn't be reached, or stopped answering.
    Connection,
    /// The disk has too little room for it.
    DiskSpace,
    /// What came isn't the file it should be. It was removed.
    Damaged,
    /// It couldn't be written to Koda's folder.
    Storage,
}

/// The model's download went on, ended or was cancelled. Sent to every client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DictationModelUpdatedNotification {
    /// The model now.
    pub model: DictationModel,
}
