//! Speech recognition on this computer, for a client's prompt box: whether it is
//! there, the download of its model, and a dictation, whose sound goes in and whose
//! words come out while it is spoken. Koda's own: Codex's dictation sends the sound to
//! OpenAI.
//!
//! Nothing that is said goes to a file or a log, or into a thread: the client has the
//! text, and the user sends it or doesn't.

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
    /// Silicon Mac with macOS 13.3 or later and came with the program for it.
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

/// `dictation/start`: a dictation begins. Its sound may follow once this is answered.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DictationStartParams {
    /// The folder that is spoken about, whose project, branch and files may be named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The project of Koda's that it is about, whose name may be said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

/// The answer to `dictation/start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DictationStartResponse {
    /// The dictation's id, on this connection.
    pub dictation_id: String,
}

/// `dictation/appendAudio`: what was heard next.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DictationAppendAudioParams {
    /// The dictation.
    pub dictation_id: String,
    /// 16-bit samples, little-endian, 16,000 a second, one channel, in base64: two
    /// seconds at most. After eleven minutes the dictation is finished, as if the client
    /// had asked for it; after two minutes without sound it ends without text.
    pub audio: String,
}

// The sound is the user's voice, and stays out of a log of the request.
impl std::fmt::Debug for DictationAppendAudioParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DictationAppendAudioParams")
            .field("dictation_id", &self.dictation_id)
            .field("audio", &format_args!("{} characters", self.audio.len()))
            .finish()
    }
}

/// `dictation/finish`: everything was said. `dictation/completed` follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DictationFinishParams {
    /// The dictation.
    pub dictation_id: String,
}

/// `dictation/cancel`: nothing more is wanted of it, and nothing more is told.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DictationCancelParams {
    /// The dictation.
    pub dictation_id: String,
}

/// The answer to `dictation/appendAudio`, `dictation/finish` and `dictation/cancel`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DictationEmptyResponse {}

/// The words so far, all of them each time. Sent to the connection that dictates.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DictationUpdatedNotification {
    /// The dictation.
    pub dictation_id: String,
    /// The first words, which rarely change any more.
    pub settled: String,
    /// Those after them, which may.
    pub guess: String,
}

/// A dictation is over. Sent to the connection that dictated, and perhaps before the
/// answer to its `dictation/start`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DictationCompletedNotification {
    /// The dictation.
    pub dictation_id: String,
    /// All that was said, empty if nothing was. Absent when it couldn't be turned into
    /// text: the words told so far are all there is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

// What was said stays out of a log.
impl std::fmt::Debug for DictationUpdatedNotification {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DictationUpdatedNotification")
            .field("dictation_id", &self.dictation_id)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for DictationCompletedNotification {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DictationCompletedNotification")
            .field("dictation_id", &self.dictation_id)
            .finish_non_exhaustive()
    }
}
