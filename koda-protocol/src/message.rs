//! Messages between threads: what the model of one sends to another, or starts
//! another with. Koda's own; Codex's app-server leaves them to its clients'
//! tools (`create_thread`, `send_message_to_thread`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::state::TrustMode;

/// A message as the user is asked about it: all that goes, and where to. On
/// `item/toolCall/requestApproval`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadMessageRequest {
    /// The sending thread's name, which goes along; "Untitled" in place of one
    /// marked `[confidential]`.
    pub from_thread_name: String,
    /// The sending thread's project, by name, which goes along too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_project_name: Option<String>,
    /// The thread it goes to; without one, it starts a new thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_thread_id: Option<String>,
    /// That thread's name, or the new one's.
    pub to_thread_name: String,
    /// The project it goes to; absent for a thread in none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_project_id: Option<String>,
    /// That project's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_project_name: Option<String>,
    /// Whether it goes to another project than the sending thread's, or out of
    /// one. Koda then always asks.
    pub to_other_project: bool,
    /// Whether the receiving thread's model may read the sending thread
    /// (`Project.openToOthers`).
    pub can_read_sender: bool,
    /// Whether the sending thread could read folders that are closed to the
    /// receiving one, so that something from them may be in the text. Koda then
    /// always asks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_open_folders: bool,
    /// The model that will read it, by its id.
    pub model: String,
    /// That model's provider, by its id.
    pub model_provider: String,
    /// Whether that model runs on the user's own computer or network.
    pub local_model: bool,
    /// The receiving thread's mode.
    pub mode: TrustMode,
    /// The folder a new thread works in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The user's own words that go along: the whole of the message in which
    /// they asked for this. Absent when they didn't type it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// What the model wrote.
    pub text: String,
    /// The files it points to, by their absolute paths. Only the paths go: the
    /// receiving thread reads them under its own rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

/// Where a message went, on the `toolCall` item that sent it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SentThreadMessage {
    /// The thread it went to.
    pub thread_id: String,
    /// What that was called then.
    pub thread_name: String,
    /// Its project's name then, if it was in one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// Whether the message started the thread.
    pub started: bool,
}
