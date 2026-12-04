//! Requests from a client to Koda.
//!
//! Each method is declared once, in [`client_requests!`], with its wire
//! name, parameters and response. The macro builds three things from that
//! list: [`ClientRequest`], the enum a server decodes; a marker type per
//! method in [`methods`], which a client names to send it and get the
//! response type back; and the method table in the schema. Codex's
//! `client_request_definitions!` is the model; the marker types are Koda's,
//! so a client can't decode a response as the wrong type.

use schemars::{JsonSchema, SchemaGenerator};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::rpc::{self, RequestId};

/// A method a client can call: its wire name, parameters and response.
pub trait Method {
    /// The wire name, such as `state/read`.
    const NAME: &'static str;
    /// What the client sends.
    type Params: Serialize + DeserializeOwned + JsonSchema;
    /// What the server answers.
    type Response: Serialize + DeserializeOwned + JsonSchema;
}

macro_rules! client_requests {
    ($(
        $(#[doc = $doc:literal])*
        $variant:ident => $wire:literal {
            params: $params:ty,
            response: $response:ty $(,)?
        }
    ),* $(,)?) => {
        /// A request from a client, decoded by method.
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(tag = "method")]
        pub enum ClientRequest {
            $(
                $(#[doc = $doc])*
                #[serde(rename = $wire)]
                $variant {
                    /// The request's id.
                    id: RequestId,
                    /// The method's parameters.
                    params: $params,
                },
            )*
        }

        impl ClientRequest {
            /// Every method's wire name.
            pub const METHODS: &'static [&'static str] = &[$($wire),*];

            /// The request's id.
            pub fn id(&self) -> &RequestId {
                match self {
                    $(Self::$variant { id, .. } => id,)*
                }
            }

            /// The method's wire name.
            pub const fn method(&self) -> &'static str {
                match self {
                    $(Self::$variant { .. } => $wire,)*
                }
            }
        }

        /// One marker type per method, for [`Method`].
        pub mod methods {
            $(
                $(#[doc = $doc])*
                #[derive(Debug, Clone, Copy)]
                pub struct $variant;

                impl super::Method for $variant {
                    const NAME: &'static str = $wire;
                    type Params = $params;
                    type Response = $response;
                }
            )*
        }

        /// The schema's method table: each method's parameters and result.
        pub(crate) fn method_schemas(generator: &mut SchemaGenerator) -> Map<String, Value> {
            let mut table = Map::new();
            $(
                table.insert(
                    $wire.to_string(),
                    serde_json::json!({
                        "params": generator.subschema_for::<$params>(),
                        "result": generator.subschema_for::<$response>(),
                    }),
                );
            )*
            table
        }
    };
}

client_requests! {
    /// The first request on a connection. Anything sent before it is
    /// refused, and so is a second one.
    Initialize => "initialize" {
        params: crate::initialize::InitializeParams,
        response: crate::initialize::InitializeResponse,
    },
    /// Stop the shared server (`koda serve`); `ifIdle` only when no session
    /// is open and no other client is connected. Answered before it stops.
    ServeStop => "serve/stop" {
        params: crate::serve::ServeStopParams,
        response: crate::serve::ServeStopResponse,
    },
    /// What a new session starts with: model, provider, context window,
    /// mode and sandbox.
    StateRead => "state/read" {
        params: crate::state::StateReadParams,
        response: crate::state::StateReadResponse,
    },
    /// Start a new session. `session/started` follows.
    SessionStart => "session/start" {
        params: crate::session::SessionStartParams,
        response: crate::session::SessionStartResponse,
    },
    /// Open an earlier session, or join one this server has open.
    SessionResume => "session/resume" {
        params: crate::session::SessionResumeParams,
        response: crate::session::SessionResumeResponse,
    },
    /// Stored sessions, newest first.
    SessionList => "session/list" {
        params: crate::session::SessionListParams,
        response: crate::session::SessionListResponse,
    },
    /// The stored sessions whose conversation contains a text, one result
    /// each with the text around the first match, as Codex's
    /// `thread/search` finds threads.
    SessionSearch => "session/search" {
        params: crate::session::SessionSearchParams,
        response: crate::session::SessionSearchResponse,
    },
    /// A stored session, without opening it, with its turns when asked.
    SessionRead => "session/read" {
        params: crate::session::SessionReadParams,
        response: crate::session::SessionReadResponse,
    },
    /// A page of a session's turns, with their items, newest first unless
    /// asked otherwise.
    SessionTurnsList => "session/turns/list" {
        params: crate::session::SessionTurnsListParams,
        response: crate::session::SessionTurnsListResponse,
    },
    /// Delete a stored session, closing it first if it is open.
    /// `session/deleted` follows.
    SessionDelete => "session/delete" {
        params: crate::session::SessionDeleteParams,
        response: crate::session::SessionDeleteResponse,
    },
    /// Archive a stored session, closing it first if it is open, as
    /// Codex's `thread/archive` does. `session/archived` follows.
    SessionArchive => "session/archive" {
        params: crate::session::SessionArchiveParams,
        response: crate::session::SessionArchiveResponse,
    },
    /// Bring an archived session back, without opening it, as Codex's
    /// `thread/unarchive` does. `session/unarchived` follows.
    SessionUnarchive => "session/unarchive" {
        params: crate::session::SessionUnarchiveParams,
        response: crate::session::SessionUnarchiveResponse,
    },
    /// Copy a stored session into a new one and open it, as Codex's
    /// `thread/fork` does.
    SessionFork => "session/fork" {
        params: crate::session::SessionForkParams,
        response: crate::session::SessionForkResponse,
    },
    /// Name a stored session; `session/name/updated` follows.
    SessionNameSet => "session/name/set" {
        params: crate::session::SessionNameSetParams,
        response: crate::session::SessionNameSetResponse,
    },
    /// Set or change an open session's goal; `session/goal/updated`
    /// follows.
    SessionGoalSet => "session/goal/set" {
        params: crate::goal::SessionGoalSetParams,
        response: crate::goal::SessionGoalSetResponse,
    },
    /// An open session's goal.
    SessionGoalGet => "session/goal/get" {
        params: crate::goal::SessionGoalGetParams,
        response: crate::goal::SessionGoalGetResponse,
    },
    /// Remove an open session's goal; `session/goal/cleared` follows.
    SessionGoalClear => "session/goal/clear" {
        params: crate::goal::SessionGoalClearParams,
        response: crate::goal::SessionGoalClearResponse,
    },
    /// Change what a session's next turns run with. A running turn keeps
    /// its own; `session/settings/updated` follows once applied.
    SessionSettingsUpdate => "session/settings/update" {
        params: crate::session::SessionSettingsUpdateParams,
        response: crate::session::SessionSettingsUpdateResponse,
    },
    /// Koda's saved settings.
    ConfigRead => "config/read" {
        params: crate::config::ConfigReadParams,
        response: crate::config::ConfigReadResponse,
    },
    /// Change saved settings, all or none.
    ConfigBatchWrite => "config/batchWrite" {
        params: crate::config::ConfigBatchWriteParams,
        response: crate::config::ConfigWriteResponse,
    },
    /// MCP servers and where each stands: a session's, or the stored ones.
    McpServerStatusList => "mcpServerStatus/list" {
        params: crate::mcp::ListMcpServerStatusParams,
        response: crate::mcp::ListMcpServerStatusResponse,
    },
    /// Every open session takes the stored MCP servers again before its
    /// next turn. Answered once the idle ones have.
    McpServerRefresh => "config/mcpServer/reload" {
        params: crate::mcp::McpServerRefreshParams,
        response: crate::mcp::McpServerRefreshResponse,
    },
    /// Sign in to an HTTP MCP server with OAuth: the page to open, then
    /// `mcpServer/oauthLogin/completed`.
    McpServerOauthLogin => "mcpServer/oauth/login" {
        params: crate::mcp::McpServerOauthLoginParams,
        response: crate::mcp::McpServerOauthLoginResponse,
    },
    /// Forget an MCP server's OAuth tokens.
    McpServerOauthLogout => "mcpServer/oauth/logout" {
        params: crate::mcp::McpServerOauthLogoutParams,
        response: crate::mcp::McpServerOauthLogoutResponse,
    },
    /// Store a provider's API key.
    ModelProviderApiKeySet => "modelProvider/apiKey/set" {
        params: crate::config::ModelProviderApiKeySetParams,
        response: crate::config::ModelProviderApiKeyResponse,
    },
    /// Forget a provider's stored API key.
    ModelProviderApiKeyRemove => "modelProvider/apiKey/remove" {
        params: crate::config::ModelProviderApiKeyRemoveParams,
        response: crate::config::ModelProviderApiKeyResponse,
    },
    /// Whether `WebSearch` has a Brave Search key. Never the key.
    WebSearchApiKeyRead => "webSearch/apiKey/read" {
        params: crate::config::WebSearchApiKeyReadParams,
        response: crate::config::WebSearchApiKeyReadResponse,
    },
    /// Store the Brave Search key `WebSearch` uses.
    WebSearchApiKeySet => "webSearch/apiKey/set" {
        params: crate::config::WebSearchApiKeySetParams,
        response: crate::config::WebSearchApiKeyResponse,
    },
    /// Forget the stored Brave Search key.
    WebSearchApiKeyRemove => "webSearch/apiKey/remove" {
        params: crate::config::WebSearchApiKeyRemoveParams,
        response: crate::config::WebSearchApiKeyResponse,
    },
    /// The models a provider offers.
    ModelList => "model/list" {
        params: crate::model::ModelListParams,
        response: crate::model::ModelListResponse,
    },
    /// The providers Koda offers, with their key status.
    ModelProviderList => "modelProvider/list" {
        params: crate::model::ModelProviderListParams,
        response: crate::model::ModelProviderListResponse,
    },
    /// Compact a session's history now. Answered at once; the compaction
    /// runs as a turn of its own, replacing a running turn.
    SessionCompactStart => "session/compact/start" {
        params: crate::session::SessionCompactStartParams,
        response: crate::session::SessionCompactStartResponse,
    },
    /// Take a turn and every later one out of an idle session's history.
    SessionRevert => "session/revert" {
        params: crate::session::SessionRevertParams,
        response: crate::session::SessionRevertResponse,
    },
    /// Koda's notes the session's model reads: its project's and the
    /// global ones.
    SessionMemoryRead => "session/memory/read" {
        params: crate::memory::SessionMemoryReadParams,
        response: crate::memory::SessionMemoryReadResponse,
    },
    /// What fills the session's context window, by category, as Claude
    /// Code's `/context` shows it.
    SessionContextRead => "session/context/read" {
        params: crate::context::SessionContextReadParams,
        response: crate::context::SessionContextReadResponse,
    },
    /// Save to Koda's notes; the session's next turn reads them.
    SessionMemoryAdd => "session/memory/add" {
        params: crate::memory::SessionMemoryAddParams,
        response: crate::memory::SessionMemoryAddResponse,
    },
    /// Replace Koda's notes with the text a person edited.
    SessionMemoryWrite => "session/memory/write" {
        params: crate::memory::SessionMemoryWriteParams,
        response: crate::memory::SessionMemoryWriteResponse,
    },
    /// A session's background processes that are still running.
    SessionBackgroundTerminalsList => "session/backgroundTerminals/list" {
        params: crate::background::BackgroundTerminalsListParams,
        response: crate::background::BackgroundTerminalsListResponse,
    },
    /// Stop one of a session's background processes.
    SessionBackgroundTerminalsTerminate => "session/backgroundTerminals/terminate" {
        params: crate::background::BackgroundTerminalsTerminateParams,
        response: crate::background::BackgroundTerminalsTerminateResponse,
    },
    /// Stop all of a session's background processes.
    SessionBackgroundTerminalsClean => "session/backgroundTerminals/clean" {
        params: crate::background::BackgroundTerminalsCleanParams,
        response: crate::background::BackgroundTerminalsCleanResponse,
    },
    /// The sub-agents a session's model can call.
    AgentList => "agent/list" {
        params: crate::agent::AgentListParams,
        response: crate::agent::AgentListResponse,
    },
    /// The skills for some folders, the host's project by default. Codex's.
    SkillsList => "skills/list" {
        params: crate::skills::SkillsListParams,
        response: crate::skills::SkillsListResponse,
    },
    /// Files and folders under some roots whose paths fuzzily match a
    /// query, best first, as Codex's `fuzzyFileSearch` finds them. A later
    /// request with the same cancellation token cancels an earlier one.
    FuzzyFileSearch => "fuzzyFileSearch" {
        params: crate::search::FuzzyFileSearchParams,
        response: crate::search::FuzzyFileSearchResponse,
    },
    /// What a folder's working tree changes against the closest commit a
    /// remote has: everything a session changed, its commands' edits
    /// included. Codex's `gitDiffToRemote`.
    GitDiffToRemote => "gitDiffToRemote" {
        params: crate::git::GitDiffToRemoteParams,
        response: crate::git::GitDiffToRemoteResponse,
    },
    /// Read a file on the host, as the user. Codex's `fs/readFile`.
    FsReadFile => "fs/readFile" {
        params: crate::fs::FsReadFileParams,
        response: crate::fs::FsReadFileResponse,
    },
    /// Write a file on the host, as the user. Codex's `fs/writeFile`.
    FsWriteFile => "fs/writeFile" {
        params: crate::fs::FsWriteFileParams,
        response: crate::fs::FsWriteFileResponse,
    },
    /// A folder's entries. Codex's `fs/readDirectory`.
    FsReadDirectory => "fs/readDirectory" {
        params: crate::fs::FsReadDirectoryParams,
        response: crate::fs::FsReadDirectoryResponse,
    },
    /// What a path is. Codex's `fs/getMetadata`.
    FsGetMetadata => "fs/getMetadata" {
        params: crate::fs::FsGetMetadataParams,
        response: crate::fs::FsGetMetadataResponse,
    },
    /// Tell this connection when a file or a folder's entries change.
    /// Codex's `fs/watch`; served on the shared server's connections.
    FsWatch => "fs/watch" {
        params: crate::fs::FsWatchParams,
        response: crate::fs::FsWatchResponse,
    },
    /// Stop a watch. Codex's `fs/unwatch`.
    FsUnwatch => "fs/unwatch" {
        params: crate::fs::FsUnwatchParams,
        response: crate::fs::FsUnwatchResponse,
    },
    /// Run a command for the client, in the sandbox unless it asks
    /// otherwise; in a terminal with `tty`. Answered when it exits.
    /// Codex's `command/exec`.
    CommandExec => "command/exec" {
        params: crate::command_exec::CommandExecParams,
        response: crate::command_exec::CommandExecResponse,
    },
    /// Type into a command `command/exec` started. Codex's.
    CommandExecWrite => "command/exec/write" {
        params: crate::command_exec::CommandExecWriteParams,
        response: crate::command_exec::CommandExecEmptyResponse,
    },
    /// Resize its terminal. Codex's.
    CommandExecResize => "command/exec/resize" {
        params: crate::command_exec::CommandExecResizeParams,
        response: crate::command_exec::CommandExecEmptyResponse,
    },
    /// Stop it. Codex's.
    CommandExecTerminate => "command/exec/terminate" {
        params: crate::command_exec::CommandExecTerminateParams,
        response: crate::command_exec::CommandExecEmptyResponse,
    },
    /// Write a feedback report, and with consent the session's logs and
    /// history, to a ZIP on the host, as Codex's does.
    FeedbackSave => "feedback/save" {
        params: crate::feedback::FeedbackSaveParams,
        response: crate::feedback::FeedbackSaveResponse,
    },
    /// Close a session the client is done with, stopping its running turn.
    SessionUnsubscribe => "session/unsubscribe" {
        params: crate::session::SessionUnsubscribeParams,
        response: crate::session::SessionUnsubscribeResponse,
    },
    /// Start a turn. Answered at once with the turn in progress, before its
    /// first notification; everything after arrives as notifications, ending
    /// with `turn/completed`. Refused while a turn is running.
    TurnStart => "turn/start" {
        params: crate::turn::TurnStartParams,
        response: crate::turn::TurnStartResponse,
    },
    /// Review the session's changes as a turn of its own, as Codex's
    /// `review/start`. Answered at once with the turn in progress, as
    /// `turn/start` is, and refused while a turn is running.
    ReviewStart => "review/start" {
        params: crate::review::ReviewStartParams,
        response: crate::review::ReviewStartResponse,
    },
    /// Stop the running turn. Answered once it has stopped, after its
    /// `turn/completed`.
    TurnInterrupt => "turn/interrupt" {
        params: crate::turn::TurnInterruptParams,
        response: crate::turn::TurnInterruptResponse,
    },
    /// Add text to the running turn. It reaches the model before its next
    /// call, as a `userMessage` item; text the turn ends without delivering
    /// gets no item.
    TurnSteer => "turn/steer" {
        params: crate::turn::TurnSteerParams,
        response: crate::turn::TurnSteerResponse,
    },
}

/// Why a [`rpc::Request`] isn't a [`ClientRequest`].
#[derive(Debug)]
pub enum DecodeError {
    /// No method has this name.
    UnknownMethod(String),
    /// The method exists; its parameters don't fit.
    InvalidParams {
        /// The method.
        method: String,
        /// What serde said.
        source: serde_json::Error,
    },
}

impl DecodeError {
    /// The JSON-RPC error to answer with.
    pub fn to_error_object(&self) -> rpc::ErrorObject {
        match self {
            Self::UnknownMethod(method) => rpc::ErrorObject::new(
                rpc::codes::METHOD_NOT_FOUND,
                format!("no method {method:?}"),
            ),
            Self::InvalidParams { method, source } => rpc::ErrorObject::new(
                rpc::codes::INVALID_PARAMS,
                format!("invalid params for {method}: {source}"),
            ),
        }
    }
}

impl TryFrom<rpc::Request> for ClientRequest {
    type Error = DecodeError;

    fn try_from(request: rpc::Request) -> Result<Self, Self::Error> {
        let rpc::Request {
            id, method, params, ..
        } = request;
        if !Self::METHODS.contains(&method.as_str()) {
            return Err(DecodeError::UnknownMethod(method));
        }
        // A method without parameters may be called with none at all.
        let params = params.unwrap_or_else(|| Value::Object(Map::new()));
        let value = serde_json::json!({ "id": id, "method": method, "params": params });
        serde_json::from_value(value)
            .map_err(|source| DecodeError::InvalidParams { method, source })
    }
}

/// The request for method `M` with `params`, as it goes on the wire.
pub fn encode<M: Method>(id: RequestId, params: &M::Params) -> serde_json::Result<rpc::Request> {
    Ok(rpc::Request::new(
        id,
        M::NAME,
        Some(serde_json::to_value(params)?),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::initialize;
    use serde_json::json;

    fn request(method: &str, params: Option<Value>) -> rpc::Request {
        rpc::Request::new(RequestId::Integer(7), method, params)
    }

    #[test]
    fn a_request_decodes_by_its_method() {
        let decoded = ClientRequest::try_from(request("state/read", Some(json!({})))).unwrap();
        assert_eq!(decoded.method(), "state/read");
        assert_eq!(decoded.id(), &RequestId::Integer(7));
        assert!(matches!(decoded, ClientRequest::StateRead { .. }));
    }

    #[test]
    fn a_method_without_parameters_may_omit_them() {
        let decoded = ClientRequest::try_from(request("state/read", None)).unwrap();
        assert!(matches!(decoded, ClientRequest::StateRead { .. }));
    }

    #[test]
    fn an_unknown_method_and_bad_params_get_their_own_codes() {
        let unknown = ClientRequest::try_from(request("thread/start", None)).unwrap_err();
        assert_eq!(unknown.to_error_object().code, rpc::codes::METHOD_NOT_FOUND);
        let bad = ClientRequest::try_from(request("initialize", Some(json!({"clientInfo": 3}))))
            .unwrap_err();
        assert_eq!(bad.to_error_object().code, rpc::codes::INVALID_PARAMS);
    }

    /// Archiving goes on the wire as Codex's `thread/archive`,
    /// `thread/unarchive` and `thread/list`'s `archived` do, with session
    /// for thread: a client written for one reads the other.
    #[test]
    fn archiving_is_on_the_wire_as_codexs() {
        use crate::ServerNotification;
        use crate::session::{
            SessionArchiveParams, SessionArchivedNotification, SessionListParams,
            SessionUnarchiveParams, SessionUnarchivedNotification,
        };
        let id = || "s-1".to_string();
        let archive = encode::<methods::SessionArchive>(
            RequestId::Integer(1),
            &SessionArchiveParams {
                session_id: id(),
                discard_worktree_changes: None,
            },
        )
        .unwrap();
        let unarchive = encode::<methods::SessionUnarchive>(
            RequestId::Integer(2),
            &SessionUnarchiveParams { session_id: id() },
        )
        .unwrap();
        for (request, method) in [
            (archive, "session/archive"),
            (unarchive, "session/unarchive"),
        ] {
            assert_eq!(request.method, method);
            assert_eq!(
                request.params,
                Some(json!({"sessionId": "s-1"})),
                "{method}"
            );
            let decoded = ClientRequest::try_from(request).unwrap();
            assert_eq!(decoded.method(), method);
        }
        // `thread/unarchive` answers with the thread; `thread/archive`, nothing.
        let restored: <methods::SessionUnarchive as Method>::Response = serde_json::from_value(
            json!({"session": {"id": "s-1", "createdAt": 1, "updatedAt": 2}}),
        )
        .unwrap();
        assert_eq!(restored.session.id, "s-1");
        let archived: <methods::SessionArchive as Method>::Response = Default::default();
        assert_eq!(serde_json::to_value(archived).unwrap(), json!({}));

        // The filter is sent only when set.
        let listing = |archived| {
            serde_json::to_value(SessionListParams {
                archived,
                ..Default::default()
            })
            .unwrap()
        };
        assert_eq!(listing(Some(true)), json!({"archived": true}));
        assert_eq!(listing(None), json!({}));

        let told = [
            (
                ServerNotification::SessionArchived(SessionArchivedNotification {
                    session_id: id(),
                }),
                "session/archived",
            ),
            (
                ServerNotification::SessionUnarchived(SessionUnarchivedNotification {
                    session_id: id(),
                }),
                "session/unarchived",
            ),
        ];
        for (notification, method) in told {
            assert_eq!(
                serde_json::to_value(notification).unwrap(),
                json!({"method": method, "params": {"sessionId": "s-1"}})
            );
        }
    }

    #[test]
    fn encode_and_decode_agree() {
        let params = initialize::InitializeParams {
            client_info: initialize::ClientInfo {
                name: "test".into(),
                version: "1".into(),
                title: None,
            },
            capabilities: None,
        };
        let wire = encode::<methods::Initialize>(RequestId::Integer(1), &params).unwrap();
        assert_eq!(wire.method, "initialize");
        assert_eq!(
            wire.params,
            Some(json!({"clientInfo": {"name": "test", "version": "1"}}))
        );
        let ClientRequest::Initialize { params: back, .. } = ClientRequest::try_from(wire).unwrap()
        else {
            panic!("decoded as another method");
        };
        assert_eq!(back, params);
    }
}
