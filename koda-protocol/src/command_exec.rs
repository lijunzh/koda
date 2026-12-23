//! `command/exec`: run a command for a client, outside any session, as
//! Codex's `command/exec` (v2, read at `86581fdabe`,
//! `app-server-protocol/src/protocol/v2/command_exec.rs`). The desktop
//! app's Terminal pane runs a shell with it, in a terminal (`tty`), its
//! output streamed as `command/exec/outputDelta` and its typing sent with
//! `command/exec/write`.
//!
//! As in Codex, a command runs in the sandbox unless the client asks for
//! `sandboxPolicy: {"type": "dangerFullAccess"}`: Koda's sandbox for the
//! command's folder, as an Auto session's commands get it (writes in that
//! folder and the temporary ones; no network), without the model's time
//! limit. Koda takes no other `sandboxPolicy` and no `permissionProfile`:
//! its sandbox has no other policies to name. A `processId` belongs to the
//! connection that started it, and its processes stop when that
//! connection closes.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `command/exec`: run a command outside any session, answered when it
/// exits. It runs in Koda's sandbox for `cwd`, as an Auto session's commands
/// do but with no network, unless `sandboxPolicy` says otherwise. It belongs
/// to this connection, and stops when that closes. Only the shared server
/// (`koda serve` on a socket) takes it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandExecParams {
    /// The program and its arguments. An empty list is refused.
    pub command: Vec<String>,
    /// The client's name for the process, unique on its connection;
    /// needed for `tty`, `streamStdin`, `streamStdoutStderr` and the
    /// `command/exec/*` calls that follow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_id: Option<String>,
    /// Run it in a terminal; implies `streamStdin` and `streamStdoutStderr`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tty: bool,
    /// Take typing from `command/exec/write`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stream_stdin: bool,
    /// Send output as `command/exec/outputDelta` rather than in the answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stream_stdout_stderr: bool,
    /// How much of each stream the answer keeps, in bytes (1 MiB when
    /// absent); not with `disableOutputCap`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_bytes_cap: Option<usize>,
    /// Keep all the output.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disable_output_cap: bool,
    /// No time limit at all; not with `timeoutMs`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disable_timeout: bool,
    /// Stop it after this many milliseconds; without it, ten seconds, as
    /// Codex's default (a terminal's client sends `disableTimeout`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<i64>,
    /// The folder to run it in, absolute; the server's when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Variables to set over the server's environment; `null` unsets one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, Option<String>>>,
    /// The terminal's size at the start, with `tty`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<CommandExecTerminalSize>,
    /// `{"type": "dangerFullAccess"}` runs it outside the sandbox; absent,
    /// it runs in it. Codex's field; Koda takes only that value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_policy: Option<serde_json::Value>,
}

/// A terminal's size in character cells.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandExecTerminalSize {
    pub rows: u16,
    pub cols: u16,
}

/// The answer to `command/exec`, once the command has exited.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandExecResponse {
    /// Its exit code; -1 when a signal ended it, 124 when the time limit did.
    pub exit_code: i32,
    /// What it printed, unless that was streamed.
    pub stdout: String,
    /// What it printed as errors, unless that was streamed.
    pub stderr: String,
}

/// `command/exec/write`: typing for a command started with `streamStdin`
/// or `tty`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandExecWriteParams {
    pub process_id: String,
    /// The bytes, base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_base64: Option<String>,
    /// Close its input after these bytes (not in a terminal: type Ctrl+D).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub close_stdin: bool,
}

/// `command/exec/resize`: the terminal's new size.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandExecResizeParams {
    pub process_id: String,
    pub size: CommandExecTerminalSize,
}

/// `command/exec/terminate`: stop it, and what it started.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandExecTerminateParams {
    pub process_id: String,
}

/// The answer to `command/exec/write`, `resize` and `terminate`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CommandExecEmptyResponse {}

/// Which stream a piece of output came from; a terminal's is `stdout`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CommandExecOutputStream {
    Stdout,
    Stderr,
}

/// `command/exec/outputDelta`: output of a command started with
/// `streamStdoutStderr` or `tty`, to the connection that started it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandExecOutputDeltaNotification {
    pub process_id: String,
    pub stream: CommandExecOutputStream,
    /// The bytes, base64.
    pub delta_base64: String,
    /// The stream's last piece: the output cap cut what followed.
    pub cap_reached: bool,
}
