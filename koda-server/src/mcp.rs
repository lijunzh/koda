//! MCP servers on the host: `mcpServerStatus/list`, `config/mcpServer/reload`,
//! the `mcp_servers.<name>` config key and the startup notification, in
//! Codex's shapes ([`koda_protocol::mcp`]). Each session runs its own
//! servers ([`koda_core::mcp::McpManager`]); the config file keeps the
//! configured ones ([`crate::config_file`]).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use koda_core::mcp::McpServerConfig;
use koda_core::mcp::client::McpClientStatus;
use koda_core::mcp::config::{
    self as core_config, DEFAULT_STARTUP_TIMEOUT_SEC, DEFAULT_TOOL_TIMEOUT_SEC, McpTransport,
};
use koda_core::mcp::manager::{McpStartupStatus, McpStatusFn, SharedMcpManager};
use koda_protocol::ServerNotification;
use koda_protocol::mcp::{
    ListMcpServerStatusParams, ListMcpServerStatusResponse, McpResource, McpServerConfigValue,
    McpServerConnectionStatus, McpServerEnvVar, McpServerStartupState, McpServerStatus,
    McpServerStatusUpdatedNotification, McpTool, SERVERS_KEY,
};
use koda_protocol::rpc::{ErrorObject, codes};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::events::Outgoing;
use crate::session::invalid;

/// The servers a session on this host starts: the config file's, with
/// this run's `-c mcp_servers.<name>` values over them (`--mcp-config`
/// gives its servers as those). A server that can't run is skipped (the
/// host warned about it after `initialize`).
pub(crate) fn configured(
    file: &koda_config::ConfigFile,
) -> Result<HashMap<String, McpServerConfig>, ErrorObject> {
    let loaded = crate::config_file::load(file)?;
    Ok(crate::config_file::servers(&loaded)
        .into_iter()
        .filter_map(|(name, value)| match to_core(&name, value) {
            Ok(server) => Some((name, server)),
            Err(e) => {
                tracing::warn!("skipping MCP server: {}", e.message);
                None
            }
        })
        .collect())
}

/// If `key_path` is `mcp_servers.<name>`, the name.
pub(crate) fn server_key(key_path: &str) -> Option<&str> {
    key_path
        .strip_prefix(SERVERS_KEY)
        .and_then(|rest| rest.strip_prefix('.'))
}

/// Check an `mcp_servers.<name>` edit as `koda mcp add` checks a server:
/// the server to save, or `None` to remove it.
pub(crate) fn check_edit(name: &str, value: Value) -> Result<Option<McpServerConfig>, ErrorObject> {
    core_config::validate_server_name(name).map_err(|e| invalid(format!("{e:#}")))?;
    match value {
        Value::Null => Ok(None),
        value => {
            let value: McpServerConfigValue = serde_json::from_value(value)
                .map_err(|e| invalid(format!("{SERVERS_KEY}.{name}: {e}")))?;
            to_core(name, value).map(Some)
        }
    }
}

/// A server in the config's shape as the engine keeps it.
fn to_core(name: &str, value: McpServerConfigValue) -> Result<McpServerConfig, ErrorObject> {
    let McpServerConfigValue {
        command,
        args,
        env,
        env_vars,
        cwd,
        url,
        bearer_token_env_var,
        http_headers,
        startup_timeout_sec,
        tool_timeout_sec,
        required,
        enabled_tools,
        disabled_tools,
        tool_input_schema_max_bytes,
        omit_tools_from,
        scopes,
    } = value;
    let refuse = |why: &str| Err(invalid(format!("{SERVERS_KEY}.{name}: {why}")));
    let transport = match (command, url) {
        (Some(command), None) => {
            if bearer_token_env_var.is_some() || !http_headers.is_empty() {
                return refuse(
                    "`bearer_token_env_var` and `http_headers` are for a server with a `url`",
                );
            }
            let mut names = Vec::new();
            for var in env_vars {
                if let McpServerEnvVar::Table {
                    source: Some(source),
                    ..
                } = &var
                    && source != "local"
                {
                    return refuse(&format!(
                        "`env_vars` takes a variable from \"local\" only, not {source:?}"
                    ));
                }
                names.push(var.name().to_string());
            }
            McpTransport::Stdio {
                command,
                args,
                env: env.into_iter().collect(),
                env_vars: names,
                cwd,
            }
        }
        (None, Some(url)) => {
            if !args.is_empty() || !env.is_empty() || !env_vars.is_empty() || cwd.is_some() {
                return refuse(
                    "`args`, `env`, `env_vars` and `cwd` are for a server with a `command`",
                );
            }
            McpTransport::Http {
                url,
                bearer_token_env_var,
                headers: http_headers.into_iter().collect(),
            }
        }
        (Some(_), Some(_)) => return refuse("give a `command` or a `url`, not both"),
        (None, None) => return refuse("give a `command` or a `url`"),
    };
    let omit_tools_from = match omit_tools_from {
        None => None,
        Some(surfaces) => {
            let mut parsed = Vec::new();
            for surface in surfaces {
                match surface.as_str() {
                    "deferred" => parsed.push(core_config::ToolSurface::Deferred),
                    other => {
                        return refuse(&format!(
                            "`omit_tools_from` takes \"deferred\", not {other:?}"
                        ));
                    }
                }
            }
            Some(parsed)
        }
    };
    let config = McpServerConfig {
        transport,
        startup_timeout_sec: startup_timeout_sec.unwrap_or(DEFAULT_STARTUP_TIMEOUT_SEC),
        tool_timeout_sec: tool_timeout_sec.unwrap_or(DEFAULT_TOOL_TIMEOUT_SEC),
        enabled_tools,
        disabled_tools,
        required,
        tool_input_schema_max_bytes,
        omit_tools_from,
        scopes,
    };
    config
        .validate()
        .map_err(|e| invalid(format!("{SERVERS_KEY}.{name}: {e:#}")))?;
    Ok(config)
}

/// A server as the engine keeps it, in the config's shape. Default
/// timeouts are left out.
pub(crate) fn to_value(config: &McpServerConfig) -> McpServerConfigValue {
    let mut value = McpServerConfigValue {
        startup_timeout_sec: (config.startup_timeout_sec != DEFAULT_STARTUP_TIMEOUT_SEC)
            .then_some(config.startup_timeout_sec),
        tool_timeout_sec: (config.tool_timeout_sec != DEFAULT_TOOL_TIMEOUT_SEC)
            .then_some(config.tool_timeout_sec),
        required: config.required,
        enabled_tools: config.enabled_tools.clone(),
        disabled_tools: config.disabled_tools.clone(),
        tool_input_schema_max_bytes: config.tool_input_schema_max_bytes,
        omit_tools_from: config
            .omit_tools_from
            .as_ref()
            .map(|surfaces| surfaces.iter().map(|_| "deferred".to_string()).collect()),
        scopes: config.scopes.clone(),
        ..McpServerConfigValue::default()
    };
    match &config.transport {
        McpTransport::Stdio {
            command,
            args,
            env,
            env_vars,
            cwd,
        } => {
            value.command = Some(command.clone());
            value.args = args.clone();
            value.env = env.clone().into_iter().collect();
            value.env_vars = env_vars.iter().map(|name| name.as_str().into()).collect();
            value.cwd = cwd.clone();
        }
        McpTransport::Http {
            url,
            bearer_token_env_var,
            headers,
        } => {
            value.url = Some(url.clone());
            value.bearer_token_env_var = bearer_token_env_var.clone();
            value.http_headers = headers.clone().into_iter().collect();
        }
    }
    value
}

/// `mcpServerStatus/list` for an open session's servers.
pub(crate) async fn session_status(
    mcp: &SharedMcpManager,
    params: &ListMcpServerStatusParams,
) -> ListMcpServerStatusResponse {
    let manager = mcp.read().await;
    let mut data: Vec<McpServerStatus> = manager
        .status_summary()
        .into_iter()
        .filter(|s| wanted(params, &s.name))
        .map(|s| McpServerStatus {
            runtime_status: match s.status {
                McpClientStatus::Connecting => McpServerConnectionStatus::Starting,
                McpClientStatus::Connected => McpServerConnectionStatus::Connected,
                McpClientStatus::Failed => McpServerConnectionStatus::Failed,
                McpClientStatus::Disconnected => McpServerConnectionStatus::NotStarted,
            },
            tools: s
                .tools
                .into_iter()
                .map(|t| {
                    let tool = McpTool {
                        name: t.name.clone(),
                        description: t.description,
                    };
                    (t.name, tool)
                })
                .collect(),
            tools_error: s.error,
            resources: s
                .resources
                .into_iter()
                .map(|r| McpResource {
                    uri: r.uri,
                    name: r.name,
                    title: r.title,
                    description: r.description,
                    mime_type: r.mime_type,
                })
                .collect(),
            auth_status: None,
            name: s.name,
        })
        .collect();
    data.sort_by(|a, b| a.name.cmp(&b.name));
    ListMcpServerStatusResponse { data }
}

/// `mcpServerStatus/list` without a session: the configured servers, none
/// started, as Codex answers from its config.
pub(crate) fn configured_status(
    configured: HashMap<String, McpServerConfig>,
    params: &ListMcpServerStatusParams,
) -> ListMcpServerStatusResponse {
    let mut data: Vec<McpServerStatus> = configured
        .into_iter()
        .filter(|(name, _)| wanted(params, name))
        .map(|(name, server)| McpServerStatus {
            auth_status: Some(auth_status(&name, &server)),
            name,
            runtime_status: McpServerConnectionStatus::NotStarted,
            tools: BTreeMap::new(),
            tools_error: None,
            resources: Vec::new(),
        })
        .collect();
    data.sort_by(|a, b| a.name.cmp(&b.name));
    ListMcpServerStatusResponse { data }
}

/// How Koda authenticates to `server`, as Codex reports it.
fn auth_status(name: &str, server: &McpServerConfig) -> koda_protocol::mcp::McpAuthStatus {
    use koda_protocol::mcp::McpAuthStatus;
    match &server.transport {
        koda_core::mcp::config::McpTransport::Stdio { .. } => McpAuthStatus::Unsupported,
        koda_core::mcp::config::McpTransport::Http {
            bearer_token_env_var: Some(_),
            ..
        } => McpAuthStatus::BearerToken,
        koda_core::mcp::config::McpTransport::Http { url, .. }
            if koda_core::mcp::oauth::has_credentials(name, url) =>
        {
            McpAuthStatus::OAuth
        }
        koda_core::mcp::config::McpTransport::Http { .. } => McpAuthStatus::Unknown,
    }
}

/// Sign in to the configured HTTP server `name`: the page to open, and the
/// sign-in under way. It asks for `scopes`, or else the server's configured
/// ones, or else what the server advertises, in Codex's order
/// (`resolve_oauth_scopes`).
pub(crate) async fn oauth_login(
    file: &koda_config::ConfigFile,
    name: &str,
    scopes: Option<Vec<String>>,
) -> Result<koda_core::mcp::oauth::Login, ErrorObject> {
    let configured = configured(file)?;
    let server = configured
        .get(name)
        .ok_or_else(|| invalid_params(format!("no MCP server named {name:?}")))?;
    let koda_core::mcp::config::McpTransport::Http { url, .. } = &server.transport else {
        return Err(invalid_params(format!(
            "{name} is a stdio server; OAuth is for streamable HTTP servers"
        )));
    };
    let scopes = scopes
        .filter(|scopes| !scopes.is_empty())
        .or_else(|| server.scopes.clone())
        .unwrap_or_default();
    koda_core::mcp::oauth::login(name, url, &scopes)
        .await
        .map_err(|e| ErrorObject::new(codes::INTERNAL_ERROR, format!("{e:#}")))
}

/// Forget the sign-in to the server `name` names, at its configured
/// address, as `codex mcp logout` finds the server in the config first.
/// Returns whether there was one.
pub(crate) fn oauth_logout(
    file: &koda_config::ConfigFile,
    name: &str,
) -> Result<bool, ErrorObject> {
    let configured = configured(file)?;
    let server = configured
        .get(name)
        .ok_or_else(|| invalid_params(format!("no MCP server named {name:?}")))?;
    let koda_core::mcp::config::McpTransport::Http { url, .. } = &server.transport else {
        return Ok(false);
    };
    koda_core::mcp::oauth::logout(name, url)
        .map_err(|e| ErrorObject::new(codes::INTERNAL_ERROR, format!("{e:#}")))
}

fn invalid_params(message: String) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message)
}

fn wanted(params: &ListMcpServerStatusParams, name: &str) -> bool {
    params
        .server_name
        .as_deref()
        .is_none_or(|only| only == name)
}

/// Send session `session_id`'s server startups as
/// `mcpServer/startupStatus/updated`.
pub(crate) fn status_fn(session_id: &str, events: &mpsc::UnboundedSender<Outgoing>) -> McpStatusFn {
    let session_id = session_id.to_string();
    let events = events.clone();
    Arc::new(move |update| {
        let (status, error) = match update.status {
            McpStartupStatus::Starting => (McpServerStartupState::Starting, None),
            McpStartupStatus::Ready => (McpServerStartupState::Ready, None),
            McpStartupStatus::Failed(why) => (McpServerStartupState::Failed, Some(why)),
            McpStartupStatus::Cancelled => (McpServerStartupState::Cancelled, None),
        };
        let _ = events.send(Outgoing::Notification(
            ServerNotification::McpServerStatusUpdated(McpServerStatusUpdatedNotification {
                session_id: session_id.clone(),
                name: update.server,
                status,
                error,
            }),
        ));
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_server_round_trips_through_the_config_shape() {
        let edit = check_edit(
            "notes",
            json!({"command": "notes-mcp", "args": ["--quiet"], "env": {"A": "1"},
                   "env_vars": ["NOTES_TOKEN", {"name": "B"}, {"name": "C", "source": "local"}],
                   "required": true}),
        )
        .unwrap();
        let config = edit.unwrap();
        assert!(config.required);
        assert_eq!(config.startup_timeout_sec, DEFAULT_STARTUP_TIMEOUT_SEC);
        let value = to_value(&config);
        assert_eq!(value.command.as_deref(), Some("notes-mcp"));
        assert_eq!(value.args, ["--quiet"]);
        assert_eq!(
            value.env_vars,
            ["NOTES_TOKEN".into(), "B".into(), "C".into()]
        );
        assert_eq!(value.startup_timeout_sec, None, "a default is left out");

        let http = check_edit(
            "mail",
            json!({"url": "https://mail.example/mcp", "bearer_token_env_var": "MAIL_TOKEN"}),
        )
        .unwrap();
        let value = to_value(&http.unwrap());
        assert_eq!(value.bearer_token_env_var.as_deref(), Some("MAIL_TOKEN"));

        let scoped = check_edit(
            "hf",
            json!({"url": "https://hf.example/mcp", "scopes": ["read"]}),
        )
        .unwrap()
        .unwrap();
        assert_eq!(scoped.scopes.as_deref(), Some(&["read".to_string()][..]));
        assert_eq!(to_value(&scoped).scopes, scoped.scopes);
    }

    /// Codex's `tool_input_schema_max_bytes` and `omit_tools_from` reach the
    /// engine and come back; `omit_tools_from` takes `deferred` only.
    #[test]
    fn schema_size_and_deferral_settings_round_trip() {
        let config = check_edit(
            "big",
            json!({"command": "big-mcp", "tool_input_schema_max_bytes": 2000,
                   "omit_tools_from": ["deferred"]}),
        )
        .unwrap()
        .unwrap();
        assert_eq!(config.schema_max_bytes(), 2000);
        assert!(!config.deferrable());
        let value = to_value(&config);
        assert_eq!(value.tool_input_schema_max_bytes, Some(2000));
        assert_eq!(
            value.omit_tools_from.as_deref(),
            Some(&["deferred".to_string()][..])
        );

        let plain = check_edit("plain", json!({"command": "x"}))
            .unwrap()
            .unwrap();
        assert!(plain.deferrable());
        assert_eq!(plain.schema_max_bytes(), 5_000);
        assert!(
            check_edit(
                "bad",
                json!({"command": "x", "omit_tools_from": ["direct"]})
            )
            .is_err()
        );
    }

    /// Every key of the config's shape is one `config.toml` can hold: a key
    /// missing from `McpServerToml` is dropped as unknown, so the setting
    /// does nothing.
    #[test]
    fn every_server_setting_is_read_from_the_config_file() {
        let full = McpServerConfigValue {
            command: Some("c".into()),
            args: vec!["a".into()],
            env: [("K".to_string(), "v".to_string())].into(),
            env_vars: vec![
                "N".into(),
                McpServerEnvVar::Table {
                    name: "T".into(),
                    source: Some("local".into()),
                },
            ],
            cwd: Some("d".into()),
            url: Some("u".into()),
            bearer_token_env_var: Some("T".into()),
            http_headers: [("H".to_string(), "v".to_string())].into(),
            startup_timeout_sec: Some(1),
            tool_timeout_sec: Some(2),
            required: true,
            enabled_tools: Some(vec!["x".into()]),
            disabled_tools: Some(vec!["y".into()]),
            tool_input_schema_max_bytes: Some(3),
            omit_tools_from: Some(vec!["deferred".into()]),
            scopes: Some(vec!["read".into()]),
        };
        let dir = tempfile::tempdir().unwrap();
        let file = koda_config::ConfigFile::in_dir(dir.path());
        let edit = koda_config::Edit {
            key_path: "mcp_servers.all".into(),
            value: serde_json::to_value(&full).unwrap(),
        };
        file.edit(None, &[edit]).expect("every key is known");
        let loaded = file.load().unwrap();
        assert!(loaded.unknown_keys.is_empty(), "{:?}", loaded.unknown_keys);
        assert_eq!(crate::config_file::servers(&loaded)["all"], full);
    }

    #[test]
    fn a_bad_server_is_refused() {
        for (name, value) in [
            ("a__b", json!({"command": "x"})),
            ("ok", json!({})),
            ("ok", json!({"command": "x", "url": "https://x"})),
            ("ok", json!({"command": "x", "bearer_token_env_var": "T"})),
            ("ok", json!({"url": "https://x", "args": ["y"]})),
            ("ok", json!({"url": "https://x", "env_vars": ["Y"]})),
            (
                "ok",
                json!({"command": "x", "env_vars": [{"name": "Y", "source": "remote"}]}),
            ),
            ("ok", json!({"command": "x", "bearer_token": "secret"})),
            ("ok", json!("x")),
        ] {
            assert!(check_edit(name, value.clone()).is_err(), "{name} {value}");
        }
        assert!(check_edit("ok", Value::Null).unwrap().is_none());
    }

    #[test]
    fn only_mcp_servers_dot_a_name_is_a_server_key() {
        assert_eq!(server_key("mcp_servers.notes"), Some("notes"));
        assert_eq!(server_key("mcp_servers"), None);
        assert_eq!(server_key("mcp_serversx.notes"), None);
        assert_eq!(server_key("model"), None);
    }
}
