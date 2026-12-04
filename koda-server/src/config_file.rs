//! The host's side of `~/.config/koda/config.toml` ([`koda_config`]):
//! `config/read` and `config/batchWrite` in Codex's shapes, the warnings a
//! client gets after `initialize`, and the one-time move of the settings
//! earlier versions kept in the database.
//!
//! The file is read again for each `config/read`, `session/start` and MCP
//! reload, so a hand edit reaches the next session without a restart.
//! Codex's TUI does the same with `config.toml`. Two layers: the user's
//! file, and this run's `-c key=value` values over it (the session flags),
//! which are never written to the file.

use std::collections::BTreeMap;
use std::path::Path;

use koda_config::{ConfigError, ConfigFile, Edit, Loaded};
use koda_core::config::{KodaConfig, ProviderType};
use koda_protocol::config::{
    ConfigBatchWriteParams, ConfigLayer, ConfigLayerMetadata, ConfigLayerSource, ConfigReadParams,
    ConfigReadResponse, ConfigWarningNotification, ConfigWriteErrorCode, ConfigWriteResponse, KEYS,
    KodaConfigValues, ModelProviderConfigValue, OverriddenMetadata, PROVIDERS_KEY,
    SandboxConfigValue, TuiConfigValue, WriteStatus,
};
use koda_protocol::mcp::{McpServerConfigValue, SERVERS_KEY};
use koda_protocol::rpc::{ErrorObject, codes};
use koda_state::db::Database;
use serde_json::{Value, json};

use crate::session::internal;

/// Read the file; an unreadable or invalid file is an error naming the
/// line.
pub(crate) fn load(file: &ConfigFile) -> Result<Loaded, ErrorObject> {
    file.load().map_err(|e| internal(e.to_string()))
}

/// The file's settings in the protocol's shape.
pub(crate) fn values(loaded: &Loaded) -> KodaConfigValues {
    let config = &loaded.config;
    KodaConfigValues {
        model: config.model.clone(),
        review_model: config.review_model.clone(),
        model_provider: config.model_provider.clone(),
        model_reasoning_effort: config.model_reasoning_effort.clone(),
        model_context_window: config.model_context_window,
        model_max_output_tokens: config.model_max_output_tokens,
        model_temperature: config.model_temperature,
        model_thinking_budget: config.model_thinking_budget,
        model_post_turn_compact_threshold_percent: config.model_post_turn_compact_threshold_percent,
        file_mentions: config.file_mentions,
        model_input_modalities: config.model_input_modalities.as_ref().map(|list| {
            list.iter()
                .map(|m| {
                    serde_json::to_value(m)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_default()
                })
                .collect()
        }),
        mode: config.mode,
        agent: config.agent.clone(),
        notes_vault: config.notes_vault.clone(),
        developer_instructions: config
            .developer_instructions
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string),
        model_providers: config
            .model_providers
            .iter()
            .map(|(id, provider)| {
                let value = ModelProviderConfigValue {
                    base_url: provider.base_url.clone(),
                    request_max_retries: provider.request_max_retries,
                    stream_max_retries: provider.stream_max_retries,
                    stream_idle_timeout_ms: provider.stream_idle_timeout_ms,
                };
                (id.clone(), value)
            })
            .collect(),
        mcp_servers: servers(loaded),
        tui: TuiConfigValue {
            syntax_highlight: config.tui.syntax_highlight,
        },
        sandbox: SandboxConfigValue {
            allow_local_binding: config.sandbox.allow_local_binding,
            network: koda_protocol::config::SandboxNetworkConfigValue {
                domains: config
                    .sandbox
                    .network
                    .domains
                    .iter()
                    .map(|(host, permission)| {
                        let word = match permission {
                            koda_config::DomainPermission::Allow => "allow",
                            koda_config::DomainPermission::Deny => "deny",
                        };
                        (host.clone(), word.to_string())
                    })
                    .collect(),
            },
        },
    }
}

/// The mode the file gives a new session, if any.
pub(crate) fn mode(loaded: &Loaded) -> Option<koda_core::trust::TrustMode> {
    loaded.config.mode
}

/// What new sessions start from: the agent the file names (`agent`, which
/// `--agent` sets for a run), else the default one, in Auto. The file's
/// model choice, settings and mode go over it for each new session, read
/// again each time ([`apply_settings`], [`mode`]).
pub(crate) fn host_config(project_root: &Path, loaded: &Loaded) -> Result<KodaConfig, String> {
    let agent = loaded.config.agent.as_deref().unwrap_or(DEFAULT_AGENT);
    let mut config = KodaConfig::load(project_root, agent).map_err(|e| format!("{e:#}"))?;
    // The agent's own `trust` is for it as a sub-agent; a session's mode
    // is the file's, else Auto, and the host's rules check it.
    config.trust = koda_core::trust::TrustMode::Auto;
    Ok(config)
}

/// The agent a session runs when the config names none.
const DEFAULT_AGENT: &str = "default";

/// Fill what a session runs with from the file, with `-c` over it. A value
/// given for this run (a flag such as `--effort`, or `-c`) wins over the
/// agent's JSON; the file's own fills in what the agent left unset. Call
/// once the session's provider is known; its `[model_providers]` entry
/// applies.
pub(crate) fn apply_settings(config: &mut KodaConfig, loaded: &Loaded) {
    let file = &loaded.config;
    let for_run = |key: &str| loaded.flag_value(key).is_some();
    let settings = &mut config.model_settings;
    fill(
        &mut settings.reasoning_effort,
        file.model_reasoning_effort.clone(),
        for_run("model_reasoning_effort"),
    );
    fill(
        &mut settings.max_tokens,
        file.model_max_output_tokens,
        for_run("model_max_output_tokens"),
    );
    fill(
        &mut settings.temperature,
        file.model_temperature,
        for_run("model_temperature"),
    );
    fill(
        &mut settings.thinking_budget,
        file.model_thinking_budget,
        for_run("model_thinking_budget"),
    );
    if (config.context_override.is_none() || for_run("model_context_window"))
        && let Some(tokens) = file.model_context_window.filter(|n| *n > 0)
    {
        let tokens = tokens as usize;
        config.context_override = Some(tokens);
        config.max_context_tokens = tokens;
        config.model_settings.max_context_tokens = tokens;
    }
    if let Some(percent) = file.model_post_turn_compact_threshold_percent {
        config.post_turn_compact_percent = percent.min(100);
    }
    if let Some(on) = file.file_mentions {
        config.file_mentions = on;
    }
    if let Some(on) = file.goals {
        config.goals = on;
    }
    if let Some(on) = file.shell_search {
        // Only where `koda` carries the programs.
        config.shell_search = on && koda_core::shell_search::available();
    }
    if let Some(judge) = file.goal_judge {
        config.goal_judge = judge;
    }
    if let Some(tokens) = file.max_goal_token_budget {
        config.max_goal_token_budget = i64::try_from(tokens).ok().filter(|t| *t > 0);
    }
    if let Some(minutes) = file.goal_checkin_minutes {
        config.goal_checkin =
            (minutes > 0).then(|| std::time::Duration::from_secs(minutes.saturating_mul(60)));
    }
    if let Some(minutes) = file.background_time_limit_minutes {
        config.background_time_limit =
            (minutes > 0).then(|| std::time::Duration::from_secs(minutes.saturating_mul(60)));
    }
    if let Some(on) = file.commit_attribution {
        config.commit_attribution = on;
    }
    if let Some(text) = file.developer_instructions.as_deref().map(str::trim) {
        config.developer_instructions = (!text.is_empty()).then(|| text.to_string());
    }
    if let Some(tokens) = file.turn_token_budget {
        config.turn_token_budget = Some(tokens);
    }
    if let Some(calls) = file.max_web_searches_per_session {
        config.max_web_searches_per_session = calls;
    }
    if let Some(calls) = file.web_search_refills_per_hour {
        config.web_search_refills_per_hour = Some(calls);
    }
    if let Some(list) = &file.model_input_modalities {
        config.input_modalities = Some(list.clone());
    }
    config.memories = file.memories.clone().into();
    // A vault that can't be used is left out, with a warning, as the
    // client hears after `initialize` ([`warnings`]).
    config.notes_vault = notes_vault(loaded).unwrap_or_else(|e| {
        tracing::warn!("{e}");
        None
    });
    // Retries are capped as Codex caps them.
    let retries =
        |n: u64| n.min(u64::from(koda_core::inference_helpers::MAX_RETRIES_SETTING)) as u32;
    if let Some(provider) = file.model_providers.get(&config.provider_type.to_string()) {
        if let Some(n) = provider.request_max_retries {
            config.request_max_retries = retries(n);
        }
        if let Some(n) = provider.stream_max_retries {
            config.stream_max_retries = retries(n);
        }
        config.stream_idle_timeout_ms = provider.stream_idle_timeout_ms;
    }
    koda_core::sandbox::set_local_binding_configured(
        file.sandbox.allow_local_binding.unwrap_or(false),
    );
    let (allowed, denied) = file.sandbox.network.split();
    koda_core::sandbox::set_network_domains(allowed, denied);
}

/// The notes vault the file names (`notes_vault`), resolved through
/// symlinks: `None` when unset, an error saying why when it can't be used
/// (not absolute, not a folder, or holding Koda's own folder, whose
/// settings would then be writable to a command once the vault is allowed).
pub(crate) fn notes_vault(loaded: &Loaded) -> Result<Option<std::path::PathBuf>, String> {
    let Some(value) = loaded.config.notes_vault.as_deref() else {
        return Ok(None);
    };
    let path = koda_config::resolve_notes_vault(value)?;
    let vault = match path.canonicalize() {
        Ok(vault) if vault.is_dir() => vault,
        Ok(_) => {
            return Err(format!(
                "notes_vault {} isn't a folder; ignoring it",
                path.display()
            ));
        }
        Err(e) => return Err(format!("notes_vault {}: {e}; ignoring it", path.display())),
    };
    if let Ok(config) = koda_config::config_dir() {
        let config = config.canonicalize().unwrap_or(config);
        if config.starts_with(&vault) {
            return Err(format!(
                "notes_vault {} holds Koda's own folder ({}); ignoring it. Name the \
                 notes folder itself.",
                vault.display(),
                config.display()
            ));
        }
    }
    Ok(Some(vault))
}

/// Put `value` in `slot` when it is unset, or whatever it holds when
/// `wins`.
fn fill<T>(slot: &mut Option<T>, value: Option<T>, wins: bool) {
    if let Some(value) = value
        && (wins || slot.is_none())
    {
        *slot = Some(value);
    }
}

/// The endpoint the file gives provider `ptype`, if any.
pub(crate) fn endpoint(loaded: &Loaded, ptype: ProviderType) -> Option<String> {
    loaded
        .config
        .model_providers
        .get(&ptype.to_string())
        .and_then(|p| p.base_url.clone())
}

fn user_layer(file: &ConfigFile) -> ConfigLayerSource {
    ConfigLayerSource::User {
        file: file.path().display().to_string(),
    }
}

/// `config/read`.
pub(crate) fn read(
    file: &ConfigFile,
    params: &ConfigReadParams,
) -> Result<ConfigReadResponse, ErrorObject> {
    let loaded = load(file)?;
    let user = ConfigLayerMetadata {
        name: user_layer(file),
        version: loaded.version.clone(),
    };
    let flags = flags_layer(&loaded);
    // A `-c` value wins over the file's for the same key.
    let mut origins: BTreeMap<String, ConfigLayerMetadata> = loaded
        .key_paths()
        .into_iter()
        .map(|path| (path, user.clone()))
        .collect();
    for path in loaded.flag_key_paths() {
        origins.insert(path, flags.clone());
    }
    let layers = params.include_layers.then(|| {
        let mut layers = vec![ConfigLayer {
            name: user_layer(file),
            version: loaded.version.clone(),
            config: serde_json::to_value(&loaded.values).unwrap_or(Value::Null),
        }];
        if !loaded.flags.is_empty() {
            layers.push(ConfigLayer {
                name: ConfigLayerSource::SessionFlags,
                version: loaded.flags_version(),
                config: serde_json::to_value(&loaded.flags).unwrap_or(Value::Null),
            });
        }
        layers
    });
    Ok(ConfigReadResponse {
        config: values(&loaded),
        origins,
        layers,
    })
}

fn flags_layer(loaded: &Loaded) -> ConfigLayerMetadata {
    ConfigLayerMetadata {
        name: ConfigLayerSource::SessionFlags,
        version: loaded.flags_version(),
    }
}

fn write_error(code: ConfigWriteErrorCode, message: impl Into<String>) -> ErrorObject {
    let mut error = ErrorObject::new(codes::INVALID_PARAMS, message);
    error.data = Some(json!({ "configWriteErrorCode": code }));
    error
}

/// `config/batchWrite`: check the edits, then apply them to the file all
/// or none. A key Koda doesn't take, or a value that doesn't fit its key,
/// refuses the whole batch with the file unchanged. Removing a key makes a
/// new session use the host's own. Open sessions take server changes on
/// `config/mcpServer/reload`.
pub(crate) fn write(
    file: &ConfigFile,
    params: ConfigBatchWriteParams,
) -> Result<ConfigWriteResponse, ErrorObject> {
    let invalid =
        |message: String| write_error(ConfigWriteErrorCode::ConfigValidationError, message);
    let current = load(file)?;
    let mut model = current.config.model.clone();
    let mut model_provider = current.config.model_provider.clone();
    let mut edits = Vec::new();
    for edit in params.edits {
        let key_path = edit.key_path;
        let value = if let Some(name) = crate::mcp::server_key(&key_path) {
            match crate::mcp::check_edit(name, edit.value)? {
                Some(server) => serde_json::to_value(crate::mcp::to_value(&server))
                    .map_err(|e| invalid(format!("{key_path}: {e}")))?,
                None => Value::Null,
            }
        } else if let Some((id, field)) = provider_key(&key_path) {
            crate::settings::provider(id)?;
            if field == "base_url" {
                string_or_null(&key_path, edit.value).map_err(invalid)?
            } else {
                edit.value
            }
        } else if key_path == "model" || key_path == "model_provider" {
            let value = string_or_null(&key_path, edit.value).map_err(invalid)?;
            let slot = if key_path == "model" {
                &mut model
            } else {
                &mut model_provider
            };
            *slot = value.as_str().map(str::to_string);
            value
        } else if key_path == "notes_vault" {
            // A path that resolves, so a typo fails here rather than at the
            // next session; whether the folder exists is checked then.
            let value = string_or_null(&key_path, edit.value).map_err(invalid)?;
            if let Some(text) = value.as_str() {
                koda_config::resolve_notes_vault(text).map_err(invalid)?;
            }
            value
        } else if KEYS.contains(&key_path.as_str())
            || key_path.starts_with("tui.")
            || key_path.starts_with("sandbox.")
        {
            // The file's schema checks the type; a window must be positive.
            if key_path == "model_context_window" && edit.value.as_u64() == Some(0) {
                return Err(invalid(
                    "model_context_window must be a positive number of tokens".into(),
                ));
            }
            edit.value
        } else {
            return Err(unknown_key(&key_path));
        };
        edits.push(Edit { key_path, value });
    }
    // The model choice as a whole: a known provider, and an alias that
    // belongs to it.
    if let Some(id) = &model_provider {
        let ptype = crate::settings::provider(id)?;
        if let Some(model) = &model {
            crate::settings::check_model(model, ptype)?;
        }
    }
    let saved = file
        .edit(params.expected_version.as_deref(), &edits)
        .map_err(|e| match e {
            ConfigError::VersionConflict { .. } => {
                write_error(ConfigWriteErrorCode::ConfigVersionConflict, e.to_string())
            }
            ConfigError::Edit(message) => invalid(message),
            ConfigError::UnknownKey(key) => unknown_key(&key),
            other => internal(format!("couldn't save the config: {other}")),
        })?;
    // A `-c` value for a written key wins until Koda restarts, as Codex
    // reports with `okOverridden`.
    let flagged = saved.flag_key_paths();
    let overridden = edits.iter().find_map(|edit| {
        flagged.iter().find(|flag| {
            *flag == &edit.key_path || flag.starts_with(&format!("{}.", edit.key_path))
        })
    });
    let (status, overridden_metadata) = match overridden {
        Some(flag) => (
            WriteStatus::OkOverridden,
            Some(OverriddenMetadata {
                message: format!(
                    "Saved, but `-c {flag}` given to this run wins over it until Koda restarts."
                ),
                overriding_layer: flags_layer(&saved),
                effective_value: flag_value(&saved, flag),
            }),
        ),
        None => (WriteStatus::Ok, None),
    };
    Ok(ConfigWriteResponse {
        status,
        version: saved.version.clone(),
        file_path: file.path().display().to_string(),
        config: values(&saved),
        overridden_metadata,
    })
}

fn unknown_key(key_path: &str) -> ErrorObject {
    write_error(
        ConfigWriteErrorCode::ConfigSchemaUnknownKey,
        format!(
            "unknown config key {key_path:?}; Koda takes {}, {PROVIDERS_KEY}.<id>.<key>, \
             {SERVERS_KEY}.<name>, tui.<key> and sandbox.<key>",
            KEYS.join(", "),
        ),
    )
}

/// The `-c` value at the dotted `path`, as JSON.
fn flag_value(loaded: &Loaded, path: &str) -> Value {
    loaded
        .flag_value(path)
        .and_then(|value| serde_json::to_value(value).ok())
        .unwrap_or(Value::Null)
}

/// If `key_path` is `model_providers.<id>.<key>`, the id and the key.
fn provider_key(key_path: &str) -> Option<(&str, &str)> {
    let rest = key_path.strip_prefix(PROVIDERS_KEY)?.strip_prefix('.')?;
    let (id, field) = rest.split_once('.')?;
    (!id.is_empty() && !field.is_empty() && !field.contains('.')).then_some((id, field))
}

fn string_or_null(key_path: &str, value: Value) -> Result<Value, String> {
    match value {
        Value::Null | Value::String(_) => Ok(value),
        other => Err(format!("{key_path} takes a string or null, not {other}")),
    }
}

/// What the client should hear about the file after `initialize`: keys
/// Koda doesn't know, which it loaded past, and servers it can't start.
pub(crate) fn warnings(file: &ConfigFile, loaded: &Loaded) -> Vec<ConfigWarningNotification> {
    let path = Some(file.path().display().to_string());
    let mut warnings: Vec<_> = loaded
        .unknown_keys
        .iter()
        .map(|key| ConfigWarningNotification {
            summary: format!(
                "Unknown key `{key}` in {}; Koda ignores it.",
                file.path().display()
            ),
            details: None,
            path: path.clone(),
        })
        .collect();
    if let Err(e) = notes_vault(loaded) {
        warnings.push(ConfigWarningNotification {
            summary: e,
            details: None,
            path: path.clone(),
        });
    }
    for (name, value) in servers(loaded) {
        if let Err(e) =
            crate::mcp::check_edit(&name, serde_json::to_value(value).unwrap_or_default())
        {
            warnings.push(ConfigWarningNotification {
                summary: format!("MCP server `{name}` won't start: {}", e.message),
                details: None,
                path: path.clone(),
            });
        }
    }
    let (allowed, denied) = loaded.config.sandbox.network.split();
    if let Err(e) =
        koda_sandbox::Filter::new::<_, &str>([]).and_then(|f| f.with_domains(&allowed, &denied))
    {
        warnings.push(ConfigWarningNotification {
            summary: format!("[sandbox.network.domains] is left out: {e:#}"),
            details: None,
            path: path.clone(),
        });
    }
    warnings
}

/// Move the settings earlier versions kept in the database into the file,
/// once: the saved model choice (`setting:last_provider`) and the MCP
/// servers (`mcp:<name>`). What the file already sets wins. The rows are
/// deleted once the file has them; if the file can't be written they stay,
/// and the next start tries again.
pub(crate) async fn migrate(db: &Database, file: &ConfigFile) {
    let choice = koda_core::last_provider::load_last_provider(db)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("couldn't read the saved model choice: {e:#}");
            None
        });
    let servers = load_legacy(db).await.unwrap_or_else(|e| {
        tracing::warn!("couldn't read the stored MCP servers: {e:#}");
        Default::default()
    });
    if choice.is_none() && servers.is_empty() {
        return;
    }
    let loaded = match file.load() {
        Ok(loaded) => loaded,
        Err(e) => {
            tracing::warn!("not moving saved settings into the config file: {e}");
            return;
        }
    };
    let mut edits = Vec::new();
    let set = |edits: &mut Vec<Edit>, key_path: String, value: Value| {
        edits.push(Edit { key_path, value });
    };
    if let Some(choice) = &choice {
        let ptype = ProviderType::from_url_or_name("", Some(&choice.provider_type));
        let id = ptype.to_string();
        if loaded.config.model_provider.is_none() && loaded.config.model.is_none() {
            set(&mut edits, "model_provider".into(), json!(id));
            let model = choice.alias.clone().unwrap_or_else(|| choice.model.clone());
            set(&mut edits, "model".into(), json!(model));
        }
        if choice.base_url != ptype.default_base_url() && endpoint(&loaded, ptype).is_none() {
            set(
                &mut edits,
                format!("{PROVIDERS_KEY}.{id}.base_url"),
                json!(choice.base_url),
            );
        }
    }
    let mut names: Vec<_> = servers.keys().collect();
    names.sort();
    for name in names {
        if !loaded.config.mcp_servers.contains_key(name) {
            let value =
                serde_json::to_value(crate::mcp::to_value(&servers[name])).unwrap_or_default();
            set(&mut edits, format!("{SERVERS_KEY}.{name}"), value);
        }
    }
    if !edits.is_empty()
        && let Err(e) = file.edit(Some(&loaded.version), &edits)
    {
        tracing::warn!("couldn't move saved settings into the config file: {e}");
        return;
    }
    if choice.is_some()
        && let Err(e) = koda_core::last_provider::delete_last_provider(db).await
    {
        tracing::warn!("couldn't delete the moved model choice: {e:#}");
    }
    if !servers.is_empty()
        && let Err(e) = delete_legacy(db).await
    {
        tracing::warn!("couldn't delete the moved MCP servers: {e:#}");
    }
    tracing::info!(
        "moved the saved model choice and {} MCP server(s) into {}",
        servers.len(),
        file.path().display()
    );
}

/// The servers in the file, in the protocol's shape.
pub(crate) fn servers(loaded: &Loaded) -> BTreeMap<String, McpServerConfigValue> {
    loaded
        .config
        .mcp_servers
        .iter()
        .filter_map(|(name, server)| {
            let value = serde_json::to_value(server).ok()?;
            match serde_json::from_value(value) {
                Ok(value) => Some((name.clone(), value)),
                Err(e) => {
                    tracing::warn!(server = %name, "skipping MCP server: {e}");
                    None
                }
            }
        })
        .collect()
}

// The rows were moved here from `koda-mcp` when it was split out: only this
// migration reads them, and the MCP crate needs no database.
use anyhow::Context as _;
use koda_core::mcp::config::McpServerConfig;
use std::collections::HashMap;

// ── MCP servers earlier versions stored in the database ───────────────────

/// Key prefix for MCP server configs in the kv_store.
const MCP_KEY_PREFIX: &str = "mcp:";

/// The servers earlier versions stored in the database, to move them into
/// the config file. A row that doesn't parse is skipped with a warning.
async fn load_legacy(db: &Database) -> anyhow::Result<HashMap<String, McpServerConfig>> {
    let rows = db
        .kv_list_prefix(MCP_KEY_PREFIX)
        .await
        .context("failed to load MCP configs from kv_store")?;

    let mut configs = HashMap::new();
    for (key, value) in rows {
        let server_name = key.strip_prefix(MCP_KEY_PREFIX).unwrap_or(&key).to_string();
        if server_name.is_empty() {
            continue;
        }
        match serde_json::from_str::<McpServerConfig>(&value) {
            Ok(config) => {
                if value.contains("\"bearer_token\"") {
                    tracing::warn!(
                        server = %server_name,
                        "this MCP server has a stored bearer token, which Koda no longer \
                         reads; put the token in an environment variable and name it with \
                         `bearer_token_env_var`"
                    );
                }
                configs.insert(server_name, config);
            }
            Err(e) => {
                tracing::warn!(
                    server = %server_name,
                    error = %e,
                    "skipping MCP server with invalid config"
                );
            }
        }
    }
    Ok(configs)
}

/// Delete every server row earlier versions stored, once they are in the
/// config file.
async fn delete_legacy(db: &Database) -> anyhow::Result<()> {
    let rows = db
        .kv_list_prefix(MCP_KEY_PREFIX)
        .await
        .context("failed to list MCP configs in kv_store")?;
    for (key, _) in rows {
        db.kv_delete(&key)
            .await
            .context("failed to delete an MCP config from kv_store")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use koda_protocol::config::ConfigEdit;
    use koda_protocol::config::MergeStrategy;

    async fn scratch() -> (tempfile::TempDir, Database, ConfigFile) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::init(dir.path()).await.unwrap();
        let file = ConfigFile::in_dir(dir.path());
        (dir, db, file)
    }

    fn batch(edits: &[(&str, Value)], expected_version: Option<String>) -> ConfigBatchWriteParams {
        ConfigBatchWriteParams {
            edits: edits
                .iter()
                .map(|(key, value)| ConfigEdit {
                    key_path: key.to_string(),
                    value: value.clone(),
                    merge_strategy: MergeStrategy::Replace,
                })
                .collect(),
            expected_version,
        }
    }

    fn code(error: &ErrorObject) -> Value {
        error.data.as_ref().unwrap()["configWriteErrorCode"].clone()
    }

    /// `notes_vault` round-trips through `config/batchWrite` and
    /// `config/read`; a relative path or a non-string is refused with the
    /// file unchanged, and `null` removes it.
    #[tokio::test]
    async fn the_notes_vault_is_written_read_and_checked() {
        let (dir, _db, file) = scratch().await;
        let vault = dir.path().join("notes");
        std::fs::create_dir(&vault).unwrap();
        let path = vault.display().to_string();
        let written = write(&file, batch(&[("notes_vault", json!(path))], None)).unwrap();
        assert_eq!(written.config.notes_vault.as_deref(), Some(path.as_str()));
        let read = read(&file, &ConfigReadParams::default()).unwrap();
        assert_eq!(read.config.notes_vault.as_deref(), Some(path.as_str()));
        assert!(read.origins.contains_key("notes_vault"));
        assert_eq!(
            notes_vault(&load(&file).unwrap()),
            Ok(Some(vault.canonicalize().unwrap()))
        );

        for (value, why) in [
            (json!("notes"), "isn't an absolute path"),
            (json!(""), "is empty"),
            (json!(42), "takes a string or null"),
        ] {
            let err = write(&file, batch(&[("notes_vault", value.clone())], None)).unwrap_err();
            assert!(err.message.contains(why), "{value}: {}", err.message);
            assert_eq!(code(&err), json!("configValidationError"), "{value}");
        }
        assert_eq!(
            file.load().unwrap().config.notes_vault.as_deref(),
            Some(path.as_str()),
            "a refused write leaves the file alone"
        );

        let cleared = write(&file, batch(&[("notes_vault", Value::Null)], None)).unwrap();
        assert_eq!(cleared.config.notes_vault, None);
    }

    /// A vault that can't be used is left out of the session, with the
    /// reason in the warnings a client gets: a missing folder, a file, or a
    /// folder holding Koda's own.
    #[tokio::test]
    async fn an_unusable_notes_vault_is_ignored_with_a_warning() {
        let (dir, _db, file) = scratch().await;
        let missing = dir.path().join("missing");
        let a_file = dir.path().join("file.md");
        std::fs::write(&a_file, "x").unwrap();
        for (value, why) in [
            (missing.display().to_string(), "No such file"),
            (a_file.display().to_string(), "isn't a folder"),
            ("/".to_string(), "holds Koda's own folder"),
        ] {
            std::fs::write(file.path(), format!("notes_vault = {value:?}\n")).unwrap();
            let loaded = load(&file).unwrap();
            let err = notes_vault(&loaded).unwrap_err();
            assert!(err.contains(why), "{value}: {err}");
            let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
            apply_settings(&mut config, &loaded);
            assert_eq!(config.notes_vault, None, "{value}");
            assert!(
                warnings(&file, &loaded)
                    .iter()
                    .any(|w| w.summary.contains(why)),
                "{value}"
            );
        }
    }

    #[tokio::test]
    async fn saved_settings_move_into_the_file_once() {
        let (_dir, db, file) = scratch().await;
        db.kv_set(
            "setting:last_provider",
            r#"{"provider_type":"lm-studio","base_url":"http://192.168.1.20:1234/v1","model":"qwen-coder","alias":null}"#,
        )
        .await
        .unwrap();
        db.kv_set(
            "mcp:notes",
            r#"{"transport":"stdio","command":"notes-mcp","args":["--quiet"]}"#,
        )
        .await
        .unwrap();

        migrate(&db, &file).await;
        let config = file.load().unwrap().config;
        assert_eq!(config.model_provider.as_deref(), Some("lm-studio"));
        assert_eq!(config.model.as_deref(), Some("qwen-coder"));
        assert_eq!(
            config.model_providers["lm-studio"].base_url.as_deref(),
            Some("http://192.168.1.20:1234/v1")
        );
        assert_eq!(
            config.mcp_servers["notes"].command.as_deref(),
            Some("notes-mcp")
        );
        assert_eq!(config.mcp_servers["notes"].args, ["--quiet"]);
        // The rows are gone, so a second start moves nothing.
        assert!(db.kv_get("setting:last_provider").await.unwrap().is_none());
        assert!(db.kv_list_prefix("mcp:").await.unwrap().is_empty());
        let before = std::fs::read_to_string(file.path()).unwrap();
        migrate(&db, &file).await;
        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), before);
    }

    #[tokio::test]
    async fn what_the_file_sets_wins_and_an_alias_stays_an_alias() {
        let (_dir, db, file) = scratch().await;
        std::fs::write(file.path(), "# mine\nmodel = \"claude-sonnet\"\n").unwrap();
        db.kv_set(
            "setting:last_provider",
            r#"{"provider_type":"anthropic","base_url":"https://api.anthropic.com","model":"claude-opus-5-5","alias":"claude-opus"}"#,
        )
        .await
        .unwrap();
        migrate(&db, &file).await;
        // The file named a model, so the saved choice doesn't replace it, and
        // the default endpoint isn't written.
        assert_eq!(
            std::fs::read_to_string(file.path()).unwrap(),
            "# mine\nmodel = \"claude-sonnet\"\n"
        );
        assert!(db.kv_get("setting:last_provider").await.unwrap().is_none());

        let (_dir, db, file) = scratch().await;
        db.kv_set(
            "setting:last_provider",
            r#"{"provider_type":"anthropic","base_url":"https://api.anthropic.com","model":"claude-opus-5-5","alias":"claude-opus"}"#,
        )
        .await
        .unwrap();
        migrate(&db, &file).await;
        assert_eq!(
            std::fs::read_to_string(file.path()).unwrap(),
            "model_provider = \"anthropic\"\nmodel = \"claude-opus\"\n"
        );
    }

    #[tokio::test]
    async fn a_broken_file_keeps_the_rows_for_next_time() {
        let (_dir, db, file) = scratch().await;
        std::fs::write(file.path(), "model = \n").unwrap();
        db.kv_set("mcp:notes", r#"{"transport":"stdio","command":"n"}"#)
            .await
            .unwrap();
        migrate(&db, &file).await;
        assert_eq!(db.kv_list_prefix("mcp:").await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn writes_check_keys_values_and_versions() {
        let (_dir, _db, file) = scratch().await;
        let unknown = write(&file, batch(&[("theme", json!("dark"))], None)).unwrap_err();
        assert_eq!(code(&unknown), "configSchemaUnknownKey");
        let wrong = write(&file, batch(&[("model", json!(5))], None)).unwrap_err();
        assert_eq!(code(&wrong), "configValidationError");
        let provider = write(
            &file,
            batch(
                &[("model_providers.nope.base_url", json!("http://x"))],
                None,
            ),
        )
        .unwrap_err();
        assert!(
            provider.message.contains("unknown provider"),
            "{provider:?}"
        );
        // An alias of another provider than the one saved is refused, and
        // nothing is written.
        let mismatch = write(
            &file,
            batch(
                &[
                    ("model_provider", json!("lm-studio")),
                    ("model", json!("claude-opus")),
                ],
                None,
            ),
        )
        .unwrap_err();
        assert!(mismatch.message.contains("claude-opus"), "{mismatch:?}");
        assert!(!file.path().exists());

        let written = write(
            &file,
            batch(
                &[
                    ("model_provider", json!("anthropic")),
                    ("model", json!("claude-opus")),
                    (
                        "model_providers.lm-studio.base_url",
                        json!("http://10.0.0.2:1234/v1"),
                    ),
                ],
                None,
            ),
        )
        .unwrap();
        assert_eq!(written.config.model.as_deref(), Some("claude-opus"));
        assert_eq!(written.file_path, file.path().display().to_string());
        let stale = write(
            &file,
            batch(
                &[("model", json!("claude-sonnet"))],
                Some("sha256:old".into()),
            ),
        )
        .unwrap_err();
        assert_eq!(code(&stale), "configVersionConflict");
        write(
            &file,
            batch(&[("model", json!("claude-sonnet"))], Some(written.version)),
        )
        .unwrap();
        // `null` removes an endpoint, and the table it leaves empty.
        write(
            &file,
            batch(&[("model_providers.lm-studio.base_url", Value::Null)], None),
        )
        .unwrap();
        assert!(
            !std::fs::read_to_string(file.path())
                .unwrap()
                .contains("model_providers")
        );
    }

    #[tokio::test]
    async fn reads_say_where_each_value_comes_from() {
        let (_dir, _db, file) = scratch().await;
        std::fs::write(
            file.path(),
            "model = \"m\"\nextra = 1\n\n[model_providers.lm-studio]\nbase_url = \"http://x\"\n",
        )
        .unwrap();
        let read = read(&file, &ConfigReadParams::default()).unwrap();
        assert_eq!(
            read.origins.keys().collect::<Vec<_>>(),
            ["extra", "model", "model_providers.lm-studio.base_url"]
        );
        let origin = &read.origins["model"];
        assert_eq!(
            origin.name,
            ConfigLayerSource::User {
                file: file.path().display().to_string()
            }
        );
        assert!(origin.version.starts_with("sha256:"));
        assert_eq!(read.layers, None);
        assert_eq!(
            read.config.model_providers["lm-studio"].base_url.as_deref(),
            Some("http://x")
        );

        let layered = read_layers(&file);
        assert_eq!(layered[0].config["extra"], 1);
    }

    fn read_layers(file: &ConfigFile) -> Vec<ConfigLayer> {
        read(
            file,
            &ConfigReadParams {
                include_layers: true,
            },
        )
        .unwrap()
        .layers
        .unwrap()
    }

    #[tokio::test]
    async fn unknown_keys_and_servers_that_cant_start_are_warned_about() {
        let (_dir, _db, file) = scratch().await;
        std::fs::write(
            file.path(),
            "modle = \"m\"\n\n[mcp_servers.both]\ncommand = \"a\"\nurl = \"http://b\"\n",
        )
        .unwrap();
        let loaded = file.load().unwrap();
        let summaries: Vec<String> = warnings(&file, &loaded)
            .into_iter()
            .map(|w| w.summary)
            .collect();
        assert_eq!(summaries.len(), 2, "{summaries:?}");
        assert!(
            summaries[0].starts_with("Unknown key `modle` in "),
            "{summaries:?}"
        );
        assert!(
            summaries[1].starts_with("MCP server `both` won't start"),
            "{summaries:?}"
        );
    }

    /// `developer_instructions` reaches the session's config, trimmed; an
    /// empty one is none.
    #[tokio::test]
    async fn developer_instructions_come_from_the_file() {
        let (_dir, _db, file) = scratch().await;
        std::fs::write(file.path(), "developer_instructions = \"  Be brief.  \"\n").unwrap();
        let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
        apply_settings(&mut config, &file.load().unwrap());
        assert_eq!(config.developer_instructions.as_deref(), Some("Be brief."));
        std::fs::write(file.path(), "developer_instructions = \"\"\n").unwrap();
        let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
        apply_settings(&mut config, &file.load().unwrap());
        assert_eq!(config.developer_instructions, None);
    }

    /// The file fills what a session runs with where the agent's JSON set
    /// nothing; the agent keeps its own.
    #[tokio::test]
    async fn the_file_fills_what_nothing_named() {
        let (_dir, _db, file) = scratch().await;
        std::fs::write(
            file.path(),
            "model_reasoning_effort = \"high\"\nmodel_context_window = 50000\n\
             model_post_turn_compact_threshold_percent = 85\n\n\
             [model_providers.lm-studio]\nrequest_max_retries = 7\nstream_max_retries = 2\n\
             stream_idle_timeout_ms = 90000\n\n[model_providers.anthropic]\nrequest_max_retries = 1\n",
        )
        .unwrap();
        let loaded = file.load().unwrap();

        let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
        apply_settings(&mut config, &loaded);
        assert_eq!(
            config.model_settings.reasoning_effort.as_deref(),
            Some("high")
        );
        assert_eq!(config.context_override, Some(50_000));
        assert_eq!(config.max_context_tokens, 50_000);
        assert_eq!(config.post_turn_compact_percent, 85);
        // The session's provider's table, not another's.
        assert_eq!(config.request_max_retries, 7);
        assert_eq!(config.stream_max_retries, 2);
        assert_eq!(config.stream_idle_timeout_ms, Some(90_000));

        // The agent's JSON keeps its value.
        let mut agent = KodaConfig::default_for_testing(ProviderType::LMStudio);
        agent.model_settings.reasoning_effort = Some("low".into());
        agent.context_override = Some(8_192);
        apply_settings(&mut agent, &loaded);
        assert_eq!(
            agent.model_settings.reasoning_effort.as_deref(),
            Some("low")
        );
        assert_eq!(agent.context_override, Some(8_192));
    }

    /// `model_input_modalities` replaces Koda's table for the model: a local
    /// model, text only by the table, takes images. `config/read` shows it,
    /// and a value that isn't text, image or pdf is refused.
    #[tokio::test]
    async fn the_file_says_what_the_model_takes() {
        use koda_config::InputModality;
        let (_dir, _db, file) = scratch().await;
        let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
        assert_eq!(config.input_modalities(), [InputModality::Text]);

        std::fs::write(
            file.path(),
            "model_input_modalities = [\"text\", \"image\"]\n",
        )
        .unwrap();
        let loaded = file.load().unwrap();
        apply_settings(&mut config, &loaded);
        assert_eq!(
            config.input_modalities(),
            [InputModality::Text, InputModality::Image]
        );
        assert_eq!(
            values(&loaded).model_input_modalities,
            Some(vec!["text".to_string(), "image".to_string()])
        );

        std::fs::write(file.path(), "model_input_modalities = [\"video\"]\n").unwrap();
        assert!(file.load().is_err(), "an unknown modality loaded");
    }

    /// A value given for this run (`--effort` is `-c
    /// model_reasoning_effort=...`) wins over the agent's JSON; the file's
    /// own fills only what the agent left unset.
    #[tokio::test]
    async fn a_run_value_wins_over_the_agent() {
        let (_dir, _db, file) = scratch().await;
        std::fs::write(
            file.path(),
            "model_temperature = 0.9
model_max_output_tokens = 4096
",
        )
        .unwrap();
        let flags = [
            "model_reasoning_effort=high",
            "model_context_window=65536",
            "model_thinking_budget=1024",
        ];
        let loaded = file
            .with_overrides(
                flags
                    .iter()
                    .map(|f| koda_config::parse_override(f).unwrap())
                    .collect(),
            )
            .load()
            .unwrap();

        let mut agent = KodaConfig::default_for_testing(ProviderType::Anthropic);
        agent.model_settings.reasoning_effort = Some("low".into());
        agent.context_override = Some(8_192);
        agent.model_settings.temperature = Some(0.1);
        apply_settings(&mut agent, &loaded);
        let settings = &agent.model_settings;
        assert_eq!(settings.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(agent.context_override, Some(65_536));
        assert_eq!(agent.max_context_tokens, 65_536);
        assert_eq!(settings.thinking_budget, Some(1024));
        // The file's temperature doesn't beat the agent's; its output
        // limit fills what the agent left unset.
        assert_eq!(settings.temperature, Some(0.1));
        assert_eq!(settings.max_tokens, Some(4096));
    }

    /// A `-c` value wins over the file's, `config/read` names it as the
    /// session flags' value, and a write it overrides says so.
    #[tokio::test]
    async fn flags_sit_over_the_file_in_reads_and_writes() {
        let (dir, _db, _) = scratch().await;
        std::fs::write(
            dir.path().join("config.toml"),
            "model = \"claude-sonnet\"\n",
        )
        .unwrap();
        let file = ConfigFile::in_dir(dir.path()).with_overrides(vec![
            koda_config::parse_override("model=claude-opus").unwrap(),
        ]);
        let read = read(
            &file,
            &ConfigReadParams {
                include_layers: true,
            },
        )
        .unwrap();
        assert_eq!(read.config.model.as_deref(), Some("claude-opus"));
        assert_eq!(read.origins["model"].name, ConfigLayerSource::SessionFlags);
        let layers = read.layers.unwrap();
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[0].config["model"], "claude-sonnet");
        assert_eq!(layers[1].name, ConfigLayerSource::SessionFlags);

        let written = write(&file, batch(&[("model", json!("claude-haiku"))], None)).unwrap();
        assert_eq!(written.status, WriteStatus::OkOverridden);
        let meta = written.overridden_metadata.unwrap();
        assert_eq!(meta.effective_value, "claude-opus");
        assert!(
            std::fs::read_to_string(file.path())
                .unwrap()
                .contains("claude-haiku")
        );

        let other = write(
            &file,
            batch(&[("model_reasoning_effort", json!("high"))], None),
        )
        .unwrap();
        assert_eq!(other.status, WriteStatus::Ok);
        assert_eq!(other.overridden_metadata, None);
    }

    #[tokio::test]
    async fn the_new_keys_are_written_and_checked() {
        let (_dir, _db, file) = scratch().await;
        write(
            &file,
            batch(
                &[
                    ("model_context_window", json!(65536)),
                    ("mode", json!("plan")),
                    ("model_providers.anthropic.request_max_retries", json!(6)),
                    ("tui.syntax_highlight", json!(false)),
                    ("sandbox.allow_local_binding", json!(true)),
                ],
                None,
            ),
        )
        .unwrap();
        let config = file.load().unwrap().config;
        assert_eq!(config.model_context_window, Some(65_536));
        assert_eq!(config.mode, Some(koda_config::TrustMode::Plan));
        assert_eq!(
            config.model_providers["anthropic"].request_max_retries,
            Some(6)
        );
        assert_eq!(config.tui.syntax_highlight, Some(false));
        assert_eq!(config.sandbox.allow_local_binding, Some(true));

        let zero = write(&file, batch(&[("model_context_window", json!(0))], None)).unwrap_err();
        assert_eq!(code(&zero), "configValidationError");
        let bad_mode = write(&file, batch(&[("mode", json!("yolo"))], None)).unwrap_err();
        assert_eq!(code(&bad_mode), "configValidationError");
        let unknown = write(&file, batch(&[("tui.theme", json!("dark"))], None)).unwrap_err();
        assert_eq!(code(&unknown), "configSchemaUnknownKey");
        let provider_field = write(
            &file,
            batch(&[("model_providers.anthropic.colour", json!(1))], None),
        )
        .unwrap_err();
        assert_eq!(code(&provider_field), "configSchemaUnknownKey");
    }
}
