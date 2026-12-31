//! The host's side of `~/.config/koda/config.toml` ([`koda_config`]):
//! `config/read` and `config/batchWrite` in Codex's shapes, the warnings a
//! client gets after `initialize`.
//!
//! The file is read again for each `config/read`, `thread/start` and MCP
//! reload, so a hand edit reaches the next thread without a restart.
//! Codex's TUI does the same with `config.toml`. Two layers: the user's
//! file, and this run's `-c key=value` values over it (the thread flags),
//! which are never written to the file.

use std::collections::BTreeMap;
use std::path::Path;

use koda_config::{ConfigError, ConfigFile, Edit, Loaded};
use koda_core::config::KodaConfig;
use koda_protocol::config::{
    ConfigBatchWriteParams, ConfigLayer, ConfigLayerMetadata, ConfigLayerSource, ConfigReadParams,
    ConfigReadResponse, ConfigWarningNotification, ConfigWriteErrorCode, ConfigWriteResponse, KEYS,
    KodaConfigValues, ModelProviderConfigValue, OverriddenMetadata, PROVIDERS_KEY,
    SandboxConfigValue, TuiConfigValue, WriteStatus,
};
use koda_protocol::mcp::{McpServerConfigValue, SERVERS_KEY};
use koda_protocol::rpc::{ErrorObject, codes};
use serde_json::{Value, json};

use crate::thread::internal;

/// Read the file; an unreadable or invalid file is an error naming the
/// line. A mistake in a client's own `config` makes its request invalid.
pub(crate) fn load(file: &ConfigFile) -> Result<Loaded, ErrorObject> {
    load_config(file).map_err(|e| match e {
        ConfigError::Override(message) if file.has_client_overrides() => {
            ErrorObject::new(codes::INVALID_REQUEST, message)
        }
        e => internal(e.to_string()),
    })
}

/// Read the config file, and refuse a `-c` value for a provider Koda
/// doesn't have, as [`ConfigFile::load`] refuses an unknown key there; it
/// can't tell, since `koda-config` doesn't know the providers. The file's
/// own are a warning after `initialize`. `koda` reads its config with this
/// before it starts anything, so a run refused for one leaves nothing
/// behind.
pub fn load_config(file: &ConfigFile) -> Result<Loaded, ConfigError> {
    // Before the keys, so that `llama.cpp`, which a key path splits at the
    // dot, gets the providers' ids rather than "unknown field".
    let flags = file.flags()?;
    if let Some((id, why)) = unknown_providers(&flags).into_iter().next() {
        return Err(file.override_error(Some(&format!("{PROVIDERS_KEY}.{id}")), why));
    }
    // Another provider named for the run would hide a mistake here.
    if let Some(id) = flags.get("model_provider").and_then(|v| v.as_str()) {
        crate::settings::provider(id)
            .map_err(|e| file.override_error(Some("model_provider"), e.message))?;
    }
    file.load()
}

/// The names under `model_providers` in `values` that are no provider's id, each
/// with what is wrong with it. TOML and `-c` split a name at its dots, so what
/// is written `llama.cpp` is a table `cpp` in `llama`: it goes by the whole name
/// here if that is one people give a provider.
fn unknown_providers(values: &koda_config::Table) -> Vec<(String, String)> {
    let mut unknown = Vec::new();
    let providers = values.get(PROVIDERS_KEY).and_then(|v| v.as_table());
    for (id, settings) in providers.into_iter().flatten() {
        let Err(why) = crate::settings::provider(id) else {
            continue;
        };
        let settings = settings.as_table();
        let split: Vec<String> = settings
            .into_iter()
            .flatten()
            .filter(|(_, value)| value.is_table())
            .map(|(rest, _)| format!("{id}.{rest}"))
            .filter(|name: &String| koda_core::config::ProviderType::from_name(name).is_some())
            .collect();
        if split.is_empty() || settings.is_some_and(|table| table.len() > split.len()) {
            unknown.push((id.clone(), why.message));
        }
        unknown.extend(split.into_iter().filter_map(|name| {
            let why = crate::settings::provider(&name).err()?;
            Some((name, why.message))
        }));
    }
    unknown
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
        model_auto_compact_token_limit: config.model_auto_compact_token_limit,
        file_mentions: config.file_mentions,
        prompt_suggestions: config.prompt_suggestions,
        goals: config.goals,
        approvals_reviewer: config.approvals_reviewer.map(|reviewer| {
            match reviewer {
                koda_config::ApprovalsReviewer::AutoReview => "auto_review",
                koda_config::ApprovalsReviewer::User => "user",
            }
            .to_string()
        }),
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
        folder_access: config
            .folder_access
            .iter()
            .map(|(path, access)| {
                use koda_protocol::project::FolderAccess as Wire;
                let access = match access {
                    koda_config::FolderAccess::Open => Wire::Open,
                    koda_config::FolderAccess::Ask => Wire::Ask,
                    koda_config::FolderAccess::Deny => Wire::Deny,
                };
                (path.clone(), access)
            })
            .collect(),
        sandbox: SandboxConfigValue {
            allow_local_binding: config.sandbox.allow_local_binding,
            commands: config.sandbox.commands.clone(),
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

/// `file` with the address the agent's own file names, if it does, for its
/// provider in this run, as if `-c` gave it: it wins over the one saved in the
/// config file, and saving a choice leaves that one alone. A `-c` of the user's
/// wins over the agent's. The saved address won once, and the prompt went to
/// another server than the agent names.
pub(crate) fn with_agents_address(
    file: ConfigFile,
    loaded: &Loaded,
    host: &KodaConfig,
) -> ConfigFile {
    let key = base_url_key(&host.provider_type.to_string());
    match &host.agent_base_url {
        Some(url) if loaded.flag_value(&key).is_none() => {
            file.with_more_overrides(vec![koda_config::Override::new(key, url.clone())])
        }
        _ => file,
    }
}

/// The model the agent's file names, where a thread on `provider` runs at the
/// address it names ([`with_agents_address`]) and `-c` gives no model: one
/// saved for another address isn't what that server has.
pub(crate) fn agents_model(loaded: &Loaded, host: &KodaConfig, provider: &str) -> Option<String> {
    let at = loaded.flag_value(&base_url_key(provider))?.as_str()?;
    let agents = host.agent_base_url.is_some()
        && host.agent_model
        && provider == host.provider_type.to_string()
        && at == host.base_url
        && loaded.flag_value("model").is_none();
    agents.then(|| host.model.clone())
}

fn base_url_key(provider: &str) -> String {
    format!("model_providers.{provider}.base_url")
}

/// The mode the file gives a new thread, if any.
pub(crate) fn mode(loaded: &Loaded) -> Option<koda_core::trust::TrustMode> {
    loaded.config.mode
}

/// What new threads start from: the agent the file names (`agent`, which
/// `--agent` sets for a run), else the default one, in Auto. The file's
/// model choice, settings and mode go over it for each new thread, read
/// again each time ([`apply_settings`], [`mode`]).
pub(crate) fn host_config(
    project_root: &Path,
    koda_home: &Path,
    loaded: &Loaded,
) -> Result<KodaConfig, String> {
    let agent = loaded.config.agent.as_deref().unwrap_or(DEFAULT_AGENT);
    let mut config =
        KodaConfig::load_in(project_root, Some(koda_home), agent).map_err(|e| format!("{e:#}"))?;
    // The agent's own `trust` is for it as a sub-agent; a thread's mode
    // is the file's, else Auto, and the host's rules check it.
    config.trust = koda_core::trust::TrustMode::Auto;
    Ok(config)
}

/// The agent a thread runs when the config names none.
const DEFAULT_AGENT: &str = "default";

/// Fill what a thread runs with from the file, with `-c` over it. A value
/// given for this run (a flag such as `--effort`, or `-c`) wins over the
/// agent's JSON; the file's own fills in what the agent left unset. Call
/// once the thread's provider is known; its `[model_providers]` entry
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
    config.auto_compact_token_limit = auto_compact_limit(file);
    if let Some(on) = file.file_mentions {
        config.file_mentions = on;
    }
    if let Some(on) = file.goals {
        config.goals = on;
    }
    if let Some(on) = file.prompt_suggestions {
        config.prompt_suggestions = on;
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
    config.approvals_reviewer = file.approvals_reviewer.unwrap_or_default();
    config.approvals_reviewer_read = if loaded.flag_value("approvals_reviewer").is_some() {
        u64::MAX
    } else {
        koda_core::auto_review::switches()
    };
    if let Some(on) = file.commit_attribution {
        config.commit_attribution = on;
    }
    if let Some(text) = file.developer_instructions.as_deref().map(str::trim) {
        config.developer_instructions = (!text.is_empty()).then(|| text.to_string());
    }
    if let Some(tokens) = file.turn_token_budget {
        config.turn_token_budget = Some(tokens);
    }
    if let Some(calls) = file.max_web_searches_per_thread {
        config.max_web_searches_per_thread = calls;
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
    config.notes_vault = notes_vault(loaded, config.koda_home.as_deref()).unwrap_or_else(|e| {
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
    config.saved_addresses = saved_addresses(loaded, config.agent_base_url.as_deref());
    // The thread's own, as each Codex thread's sandbox is: a `config`
    // map one client sends with `thread/start` stays in that thread.
    config.allow_local_binding = file.sandbox.allow_local_binding.unwrap_or(false);
    config.network_domains = file.sandbox.network.split();
    koda_core::saved_commands::remember(file.sandbox.commands.clone());
}

/// The addresses the file gives providers, with `-c` over them, for the
/// thread's sub-agents. The one the thread's own agent names (`agents`) is
/// among the `-c` values ([`with_agents_address`]) and is for that agent alone:
/// another on the same provider goes to the file's.
fn saved_addresses(
    loaded: &Loaded,
    agents: Option<&str>,
) -> std::collections::BTreeMap<String, String> {
    let in_file = |id: &str| {
        let provider = loaded.values.get("model_providers")?.get(id)?;
        Some(provider.get("base_url")?.as_str()?.to_string())
    };
    let providers = loaded.config.model_providers.iter();
    providers
        .filter_map(|(id, provider)| {
            let flag = loaded
                .flag_value(&base_url_key(id))
                .and_then(|v| v.as_str());
            let address = if agents.is_some() && flag == agents {
                in_file(id)?
            } else {
                provider.base_url.clone()?
            };
            Some((id.clone(), address))
        })
        .collect()
}

/// The notes vault the file names (`notes_vault`), resolved through
/// symlinks: `None` when unset, an error saying why when it can't be used
/// (not absolute, not a folder, or holding Koda's own folder, whose
/// settings would then be writable to a command once the vault is allowed).
pub(crate) fn notes_vault(
    loaded: &Loaded,
    koda_home: Option<&Path>,
) -> Result<Option<std::path::PathBuf>, String> {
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
    if let Some(config) = koda_home {
        let config = config
            .canonicalize()
            .unwrap_or_else(|_| config.to_path_buf());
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

/// The file's `model_auto_compact_token_limit` as a thread takes it: a
/// positive number of tokens, or none.
pub(crate) fn auto_compact_limit(file: &koda_config::ConfigToml) -> Option<usize> {
    file.model_auto_compact_token_limit
        .filter(|n| *n > 0)
        .and_then(|n| usize::try_from(n).ok())
}

/// `config/batchWrite`: check the edits, then apply them to the file all
/// or none. A key Koda doesn't take, or a value that doesn't fit its key,
/// refuses the whole batch with the file unchanged. Removing a key makes a
/// new thread use the host's own. Open threads take server changes on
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
            // What is there under a wrong name can be removed.
            if !edit.value.is_null() {
                crate::settings::provider(id)?;
            }
            if field == "base_url" {
                string_or_null(&key_path, edit.value).map_err(invalid)?
            } else {
                edit.value
            }
        } else if edit.value.is_null() && key_path.starts_with(&format!("{PROVIDERS_KEY}.")) {
            Value::Null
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
            // next thread; whether the folder exists is checked then.
            let value = string_or_null(&key_path, edit.value).map_err(invalid)?;
            if let Some(text) = value.as_str() {
                koda_config::resolve_notes_vault(text).map_err(invalid)?;
            }
            value
        } else if key_path == koda_protocol::config::FOLDER_ACCESS_KEY {
            // One that can't be told apart would stop every thread.
            if !edit.value.is_null() {
                let list = serde_json::from_value(edit.value.clone())
                    .map_err(|e| invalid(format!("{key_path}: {e}")))?;
                koda_core::closed_folders::FolderRules::new(&list, &Default::default())
                    .map_err(|e| invalid(format!("{e:#}")))?;
            }
            edit.value
        } else if KEYS.contains(&key_path.as_str())
            || key_path.starts_with("tui.")
            || key_path.starts_with("sandbox.")
            || key_path.starts_with("mac_apps.")
        {
            // The file's schema checks the type; a window must be positive.
            if key_path == "model_auto_compact_token_limit"
                && !(edit.value.is_null() || edit.value.as_u64().is_some_and(|n| n > 0))
            {
                return Err(invalid(
                    "model_auto_compact_token_limit must be a positive number of tokens, or null for Koda's own (85% of the window)".into(),
                ));
            }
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
    // Hosts and commands allowed for good, or no longer, reach every thread
    // running now.
    if edits
        .iter()
        .any(|edit| edit.key_path == "sandbox" || edit.key_path.starts_with("sandbox."))
    {
        remember_hosts(&saved);
        koda_core::saved_commands::remember(saved.config.sandbox.commands.clone());
    }
    // Who answers for the user, too.
    if edits
        .iter()
        .any(|edit| edit.key_path == "approvals_reviewer")
    {
        koda_core::auto_review::switch(saved.config.approvals_reviewer.unwrap_or_default());
    }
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

/// `[sandbox.network.domains]` as `saved` has it, for every thread in the
/// process ([`koda_core::network_approval::remember_hosts`]).
fn remember_hosts(saved: &Loaded) {
    koda_core::network_approval::remember_hosts(saved.config.sandbox.network.domains.iter().map(
        |(host, permission)| {
            (
                host.clone(),
                *permission == koda_config::DomainPermission::Allow,
            )
        },
    ));
}

/// Save `host` as allowed or refused for good in `[sandbox.network.domains]`,
/// as a network approval's "don't ask again" answers (Codex's network
/// policy amendment, which Codex saves as a `network_rule`). The table is
/// written whole: a host has dots, which a key path splits on.
///
/// Only the file's own table is written back: a thread's `config` map or
/// a `-c` value stays in its thread or run, as Codex writes a config edit
/// to the file alone.
pub(crate) fn save_host(file: &ConfigFile, host: &str, allow: bool) -> Result<(), ErrorObject> {
    use koda_protocol::config::{ConfigEdit, MergeStrategy};
    // Only a host, never a pattern: a key in `[sandbox.network.domains]` is
    // read back as one, so `*.example.com` saved here would allow every
    // name under it. Codex saves only the host it asked about, parsed.
    if !koda_sandbox::is_valid_host(host) {
        return Err(write_error(
            ConfigWriteErrorCode::ConfigValidationError,
            format!("{host:?} is not a host name or an IP address"),
        ));
    }
    let file = &ConfigFile::new(file.path());
    let loaded = load(file)?;
    let mut domains: serde_json::Map<String, Value> = loaded
        .config
        .sandbox
        .network
        .domains
        .iter()
        .map(|(pattern, permission)| {
            let word = match permission {
                koda_config::DomainPermission::Allow => "allow",
                koda_config::DomainPermission::Deny => "deny",
            };
            (pattern.clone(), json!(word))
        })
        .collect();
    domains.insert(
        host.to_ascii_lowercase(),
        json!(if allow { "allow" } else { "deny" }),
    );
    write(
        file,
        ConfigBatchWriteParams {
            edits: vec![ConfigEdit {
                key_path: "sandbox.network.domains".into(),
                value: Value::Object(domains),
                merge_strategy: MergeStrategy::Replace,
            }],
            expected_version: None,
        },
    )
    .map(|_| ())
}

/// Keep `rules` for `repository` in `[sandbox.commands]`, beside what is
/// there, as a prompt's "don't ask again in this repository" answers. The
/// table is written whole, as [`save_host`] does: a folder has dots.
pub(crate) fn save_commands(
    file: &ConfigFile,
    repository: &str,
    rules: Vec<String>,
) -> Result<(), ErrorObject> {
    use koda_protocol::config::{ConfigEdit, MergeStrategy};
    let file = &ConfigFile::new(file.path());
    // Another write in between is taken in, not written over.
    for last in [false, false, true] {
        let loaded = load(file)?;
        let mut commands = loaded.config.sandbox.commands;
        let kept = commands.entry(repository.to_string()).or_default();
        for rule in &rules {
            if !kept.contains(rule) {
                kept.push(rule.clone());
            }
        }
        let written = write(
            file,
            ConfigBatchWriteParams {
                edits: vec![ConfigEdit {
                    key_path: "sandbox.commands".into(),
                    value: json!(commands),
                    merge_strategy: MergeStrategy::Replace,
                }],
                expected_version: Some(loaded.version),
            },
        );
        if written.is_ok() || last {
            return written.map(|_| ());
        }
    }
    Ok(())
}

fn unknown_key(key_path: &str) -> ErrorObject {
    write_error(
        ConfigWriteErrorCode::ConfigSchemaUnknownKey,
        format!(
            "unknown config key {key_path:?}; Koda takes {}, {PROVIDERS_KEY}.<id>.<key>, \
             {SERVERS_KEY}.<name>, tui.<key>, sandbox.<key> and mac_apps.<key>",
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
/// Koda doesn't know, which it loaded past, tables for providers it doesn't
/// have, and servers it can't start.
pub(crate) fn warnings(file: &ConfigFile, loaded: &Loaded) -> Vec<ConfigWarningNotification> {
    let path = Some(file.path().display().to_string());
    let providers = unknown_providers(&loaded.values);
    let mut warnings: Vec<_> = loaded
        .unknown_keys
        .iter()
        // `llama.cpp` is told once, as a provider.
        .filter(|key| {
            let name = key
                .strip_prefix(PROVIDERS_KEY)
                .and_then(|k| k.strip_prefix('.'));
            !providers.iter().any(|(id, _)| Some(id.as_str()) == name)
        })
        .map(|key| ConfigWarningNotification {
            summary: format!(
                "Unknown key `{key}` in {}; Koda ignores it.",
                file.path().display()
            ),
            details: None,
            path: path.clone(),
        })
        .collect();
    for (id, why) in providers {
        warnings.push(ConfigWarningNotification {
            summary: format!(
                "[{PROVIDERS_KEY}.{id}] in {} is ignored: {why}",
                file.path().display(),
            ),
            details: None,
            path: path.clone(),
        });
    }
    // The model choice ([`crate::settings::with_saved`]).
    let choice = match (&loaded.config.model_provider, &loaded.config.model) {
        (Some(id), _) => crate::settings::provider(id)
            .err()
            .map(|e| format!("model_provider in {}: {}", file.path().display(), e.message)),
        (None, Some(model)) => Some(format!(
            "`model = {model:?}` is ignored: it needs `model_provider` beside it, the provider \
             whose model it is."
        )),
        (None, None) => None,
    };
    if let Some(summary) = choice {
        warnings.push(ConfigWarningNotification {
            summary,
            details: None,
            path: path.clone(),
        });
    }
    // The file's own folder, which is the host's.
    if let Err(e) = notes_vault(loaded, file.path().parent()) {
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
    // One that isn't there closes nothing, which a misspelt path would hide.
    let list = &loaded.config.folder_access;
    let folders = koda_core::closed_folders::FolderRules::new(list, &Default::default());
    let wrong = match &folders {
        Err(e) => vec![format!("No thread can run anything: {e:#}.")],
        Ok(rules) => {
            let missing = |path: &std::path::Path| {
                format!(
                    "There is no {}, which folder_access closes.",
                    path.display()
                )
            };
            rules.missing().map(missing).collect()
        }
    };
    warnings.extend(wrong.into_iter().map(|summary| ConfigWarningNotification {
        summary,
        details: None,
        path: path.clone(),
    }));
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

#[cfg(test)]
mod tests {
    use super::*;
    use koda_core::config::ProviderType;
    use koda_protocol::config::ConfigEdit;
    use koda_protocol::config::MergeStrategy;
    use koda_state::db::Database;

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
            notes_vault(&load(&file).unwrap(), file.path().parent()),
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

    /// `model_auto_compact_token_limit` is written and read as Codex's, a
    /// thread takes it, and only a positive number of tokens or `null` (Koda's
    /// own 85%) is accepted.
    #[tokio::test]
    async fn the_auto_compact_limit_is_written_read_and_taken() {
        let (_dir, _db, file) = scratch().await;
        let written = write(
            &file,
            batch(&[("model_auto_compact_token_limit", json!(500_000))], None),
        )
        .unwrap();
        assert_eq!(written.config.model_auto_compact_token_limit, Some(500_000));
        let loaded = load(&file).unwrap();
        assert_eq!(auto_compact_limit(&loaded.config), Some(500_000));
        let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
        apply_settings(&mut config, &loaded);
        assert_eq!(config.auto_compact_token_limit, Some(500_000));

        for value in [json!(0), json!(-5), json!("1M")] {
            let err = write(
                &file,
                batch(&[("model_auto_compact_token_limit", value.clone())], None),
            )
            .unwrap_err();
            assert!(
                err.message.contains("positive number of tokens"),
                "{value}: {}",
                err.message
            );
        }
        let cleared = write(
            &file,
            batch(&[("model_auto_compact_token_limit", Value::Null)], None),
        )
        .unwrap();
        assert_eq!(cleared.config.model_auto_compact_token_limit, None);
        assert_eq!(auto_compact_limit(&load(&file).unwrap().config), None);
    }

    /// "Don't ask again in this repository" keeps the commands beside what is
    /// there, each once.
    #[test]
    fn allowed_commands_are_kept_by_repository() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[sandbox.commands]\n\"/r/b.c\" = [\"make\"]\n").unwrap();
        let file = ConfigFile::new(&path);
        let rules = |list: &[&str]| list.iter().map(ToString::to_string).collect::<Vec<_>>();
        save_commands(&file, "/r/a.b", rules(&["git push", "git commit *"])).unwrap();
        save_commands(&file, "/r/a.b", rules(&["git push", "git fetch *"])).unwrap();
        let kept = load(&file).unwrap().config.sandbox.commands;
        assert_eq!(kept["/r/a.b"], ["git push", "git commit *", "git fetch *"]);
        assert_eq!(kept["/r/b.c"], ["make"]);
    }

    /// A thread that is open goes by a command allowed for good at once, and
    /// asks again as soon as it is removed.
    #[test]
    fn a_kept_command_reaches_open_threads_and_so_does_its_removal() {
        let dir = tempfile::tempdir().unwrap();
        let repository = dir.path().canonicalize().unwrap();
        std::fs::create_dir(repository.join(".git")).unwrap();
        let file = ConfigFile::new(repository.join("config.toml"));
        std::fs::write(file.path(), "").unwrap();
        let thread = koda_core::trust::ThreadAllows::default();
        let covered = || {
            let args = json!({"command": "make test", "outside_sandbox": true});
            let effect = koda_core::trust::resolve_tool_effect("Bash", &args);
            thread.covers("Bash", &args, effect, &repository, None)
        };
        assert!(!covered());
        let name = repository.to_str().unwrap();
        save_commands(&file, name, vec!["make test".into()]).unwrap();
        assert!(covered(), "allowed for good");
        write(&file, batch(&[("sandbox.commands", json!({}))], None)).unwrap();
        assert!(!covered(), "removed");
    }

    /// Turning the second model on or off reaches a thread that is open; a
    /// host or a command saved for good doesn't touch it, and neither changes
    /// what `-c` gave.
    #[tokio::test]
    async fn who_approves_changes_only_when_it_is_switched() {
        let (_dir, _db, file) = scratch().await;
        let open = |file: &ConfigFile| {
            let mut config = KodaConfig::default_for_testing(ProviderType::Anthropic);
            config.model_settings.model = "claude-opus-5-6".into();
            apply_settings(&mut config, &load(file).unwrap());
            config
        };
        let is_on = koda_core::auto_review::is_on;
        let thread = open(&file);
        assert!(is_on(&thread));
        write(&file, batch(&[("approvals_reviewer", json!("user"))], None)).unwrap();
        assert!(!is_on(&thread), "the open thread");
        assert!(!is_on(&open(&file)), "a new one");
        save_host(&file, "github.com", true).unwrap();
        save_commands(&file, "/r/a", vec!["make".into()]).unwrap();
        assert!(!is_on(&thread), "a saved host says nothing about it");
        // Changed by hand: a thread opened then goes by the file.
        std::fs::write(file.path(), "approvals_reviewer = \"auto_review\"\n").unwrap();
        assert!(is_on(&open(&file)));
        write(&file, batch(&[("approvals_reviewer", Value::Null)], None)).unwrap();
        assert!(is_on(&thread), "back to the default");
    }

    /// A network approval's "don't ask again" saves the host as one key of
    /// `[sandbox.network.domains]` (its dots kept), next to what was there,
    /// and every thread in the process takes it.
    #[tokio::test]
    async fn a_host_is_saved_for_good() {
        let (_dir, _db, file) = scratch().await;
        std::fs::write(
            file.path(),
            "[sandbox.network.domains]\n\"*.crates.io\" = \"allow\"\n",
        )
        .unwrap();
        save_host(&file, "GitHub.com", true).unwrap();
        save_host(&file, "tracker.example", false).unwrap();
        // Never a pattern: a key is read back as one.
        save_host(&file, "*.s3.amazonaws.com", true).unwrap_err();
        let loaded = load(&file).unwrap();
        let domains = &loaded.config.sandbox.network.domains;
        assert_eq!(
            domains.get("github.com"),
            Some(&koda_config::DomainPermission::Allow)
        );
        assert_eq!(
            domains.get("tracker.example"),
            Some(&koda_config::DomainPermission::Deny)
        );
        assert_eq!(
            domains.get("*.crates.io"),
            Some(&koda_config::DomainPermission::Allow)
        );
        assert_eq!(domains.get("*.s3.amazonaws.com"), None);
        let text = std::fs::read_to_string(file.path()).unwrap();
        assert!(text.contains("\"github.com\" = \"allow\""), "{text}");
    }

    /// A vault that can't be used is left out of the thread, with the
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
            let err = notes_vault(&loaded, file.path().parent()).unwrap_err();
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

    /// The private folders are written whole, and only a list that threads can be
    /// held to.
    #[tokio::test]
    async fn private_folders_are_checked_before_they_are_saved() {
        let (_dir, _db, file) = scratch().await;
        let list = json!({"~/notes/family": "ask", "/keys.md": "deny"});
        write(&file, batch(&[("folder_access", list)], None)).unwrap();
        let listed = || load(&file).unwrap().config.folder_access;
        let before = listed();
        assert_eq!(before.len(), 2);
        for wrong in [
            json!({"/": "ask"}),
            json!({"/what?": "ask"}),
            json!({"notes": "ask"}),
            json!({"/notes": "closed"}),
            json!(["/notes"]),
        ] {
            let refused = write(&file, batch(&[("folder_access", wrong.clone())], None));
            let refused = refused.unwrap_err();
            assert_eq!(code(&refused), "configValidationError", "{wrong}");
        }
        assert_eq!(listed(), before);
        write(&file, batch(&[("folder_access", Value::Null)], None)).unwrap();
        assert!(listed().is_empty());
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

    /// The addresses the file gives providers go along with a thread's config,
    /// for its sub-agents on them, whatever the thread runs on.
    #[tokio::test]
    async fn a_thread_knows_the_saved_addresses() {
        let (_dir, _db, file) = scratch().await;
        let table = "[model_providers.ollama]\nbase_url = \"http://10.0.0.1:11434/v1\"\n\n\
                     [model_providers.openai]\nrequest_max_retries = 1\n";
        std::fs::write(file.path(), table).unwrap();
        let mut config = KodaConfig::default_for_testing(ProviderType::Anthropic);
        apply_settings(&mut config, &load(&file).unwrap());
        let saved = |config: &KodaConfig| -> Vec<(String, String)> {
            config.saved_addresses.clone().into_iter().collect()
        };
        let ollama = |url: &str| [("ollama".to_string(), url.to_string())];
        assert_eq!(saved(&config), ollama("http://10.0.0.1:11434/v1"));

        // The address the thread's own agent names is that agent's alone.
        let mut host = KodaConfig::default_for_testing(ProviderType::Ollama);
        host.base_url = "http://10.0.0.2/v1".into();
        host.agent_base_url = Some(host.base_url.clone());
        let run = with_agents_address(file.clone(), &load(&file).unwrap(), &host);
        let loaded = load(&run).unwrap();
        assert_eq!(
            values(&loaded).model_providers["ollama"]
                .base_url
                .as_deref(),
            Some("http://10.0.0.2/v1")
        );
        apply_settings(&mut host, &loaded);
        assert_eq!(saved(&host), ollama("http://10.0.0.1:11434/v1"));

        // One of the user's own for this run counts as saved.
        let flag = "model_providers.ollama.base_url=\"http://10.0.0.3/v1\"";
        let run = file
            .clone()
            .with_overrides(vec![koda_config::parse_override(flag).unwrap()]);
        apply_settings(&mut host, &load(&run).unwrap());
        assert_eq!(saved(&host), ollama("http://10.0.0.3/v1"));
    }

    /// A provider's settings count under its own id only, as in Codex. Any
    /// other name, one that `--provider` or an agent takes included, is an
    /// unknown key: `-c` refuses it, and the file's is warned about and left
    /// out. Both say the id. It was dropped, and nothing said so.
    #[tokio::test]
    async fn a_provider_table_under_another_name_is_refused_or_warned_about() {
        let (_dir, _db, file) = scratch().await;
        for (name, says) in [
            ("lmstudio", "did you mean \"lm-studio\"?"),
            ("LM-Studio", "did you mean \"lm-studio\"?"),
            ("llamacpp", "did you mean \"llama-cpp\"?"),
            ("claude", "did you mean \"anthropic\"?"),
            ("google", "did you mean \"gemini\"?"),
            ("xai", "did you mean \"grok\"?"),
            ("OpenAI", "did you mean \"openai\"?"),
            // Nothing like it: every id is listed.
            ("nope", "Koda offers lm-studio, ollama, llama-cpp, openai"),
        ] {
            let flag = format!("model_providers.{name}.request_max_retries=0");
            let run = file
                .clone()
                .with_overrides(vec![koda_config::parse_override(&flag).unwrap()]);
            let refused = load(&run).expect_err(&flag).message;
            assert!(
                refused.contains(&format!("-c model_providers.{name}: ")) && refused.contains(says),
                "{refused}"
            );

            // In the file it is ignored, for the provider it means too. With
            // the right table there as well, that one is in force.
            std::fs::write(
                file.path(),
                format!(
                    "[model_providers.{name}]\nrequest_max_retries = 0\n\n\
                     [model_providers.lm-studio]\nrequest_max_retries = 7\n"
                ),
            )
            .unwrap();
            let loaded = load(&file).unwrap();
            let summaries: Vec<String> = warnings(&file, &loaded)
                .into_iter()
                .map(|w| w.summary)
                .collect();
            assert_eq!(summaries.len(), 1, "{name}: {summaries:?}");
            assert!(
                summaries[0].starts_with(&format!("[model_providers.{name}] in "))
                    && summaries[0].contains(says),
                "{summaries:?}"
            );
            for id in ProviderType::OFFERED {
                let mut config = KodaConfig::default_for_testing(id);
                let unset = config.request_max_retries;
                apply_settings(&mut config, &loaded);
                let own = if id == ProviderType::LMStudio {
                    7
                } else {
                    unset
                };
                assert_eq!(config.request_max_retries, own, "{name}, on {id}");
            }
            std::fs::remove_file(file.path()).unwrap();
        }
        // A dot splits a name in `-c` and in the file alike; it is told as it
        // was written, and once.
        let says = "unknown provider \"llama.cpp\"; did you mean \"llama-cpp\"?";
        let run = file.clone().with_overrides(vec![
            koda_config::parse_override("model_providers.llama.cpp.request_max_retries=0").unwrap(),
        ]);
        let refused = load(&run).unwrap_err().message;
        assert_eq!(refused, format!("-c model_providers.llama.cpp: {says}"));
        for header in ["llama.cpp", "\"llama.cpp\""] {
            let table = format!("[model_providers.{header}]\nrequest_max_retries = 0\n");
            std::fs::write(file.path(), table).unwrap();
            let told = warnings(&file, &load(&file).unwrap());
            assert_eq!(told.len(), 1, "{told:?}");
            assert!(told[0].summary.ends_with(says), "{told:?}");
        }
        // What is beside it isn't passed over.
        std::fs::write(
            file.path(),
            "[model_providers.llama]\nrequest_max_retries = 0\ncpp = {}\n",
        )
        .unwrap();
        assert_eq!(warnings(&file, &load(&file).unwrap()).len(), 2);
        std::fs::remove_file(file.path()).unwrap();

        for id in ProviderType::OFFERED {
            let flag = format!("model_providers.{id}.request_max_retries=0");
            let run = file
                .clone()
                .with_overrides(vec![koda_config::parse_override(&flag).unwrap()]);
            let loaded = load(&run).unwrap();
            assert_eq!(warnings(&run, &loaded), [], "{id}");
            let mut config = KodaConfig::default_for_testing(id);
            apply_settings(&mut config, &loaded);
            assert_eq!(config.request_max_retries, 0, "{id}");
        }
    }

    /// A client can remove what stands under a wrong name, and set nothing there.
    #[tokio::test]
    async fn a_misnamed_provider_table_can_be_removed() {
        use koda_protocol::config::{ConfigEdit, MergeStrategy};
        let (_dir, _db, file) = scratch().await;
        let edit = |key_path: &str, value: Value| {
            let edits = vec![ConfigEdit {
                key_path: key_path.into(),
                value,
                merge_strategy: MergeStrategy::Replace,
            }];
            write(
                &file,
                ConfigBatchWriteParams {
                    edits,
                    expected_version: None,
                },
            )
        };
        for (header, key) in [
            ("lmstudio", "lmstudio.base_url"),
            ("lmstudio", "lmstudio"),
            ("llama.cpp", "llama.cpp.base_url"),
            ("\"llama.cpp\"", "llama.cpp.base_url"),
        ] {
            let key = format!("model_providers.{key}");
            let table = format!("[model_providers.{header}]\nbase_url = \"http://x\"\n");
            std::fs::write(file.path(), &table).unwrap();
            edit(&key, json!("http://y")).expect_err("no such provider");
            assert_eq!(std::fs::read_to_string(file.path()).unwrap(), table);
            edit(&key, Value::Null).unwrap_or_else(|e| panic!("{key}: {e:?}"));
            assert_eq!(std::fs::read_to_string(file.path()).unwrap(), "", "{key}");
        }
    }

    /// A model without its provider is ignored, and an unknown provider would be
    /// when the run names another: both are said.
    #[tokio::test]
    async fn a_model_choice_that_doesnt_count_is_warned_about() {
        let (_dir, _db, file) = scratch().await;
        for (text, says) in [
            ("model = \"my-model\"\n", Some("needs `model_provider`")),
            ("model = \"m\"\nmodel_provider = \"ollama\"\n", None),
            ("model_provider = \"ollama\"\n", None),
            (
                "model = \"m\"\nmodel_provider = \"lmstudio\"\n",
                Some("did you mean \"lm-studio\"?"),
            ),
        ] {
            std::fs::write(file.path(), text).unwrap();
            let told = warnings(&file, &load(&file).unwrap());
            assert_eq!(told.len(), usize::from(says.is_some()), "{text}: {told:?}");
            if let Some(says) = says {
                assert!(told[0].summary.contains(says), "{told:?}");
            }
        }
        std::fs::remove_file(file.path()).unwrap();
        let run = file.with_overrides(vec![
            koda_config::parse_override("model_provider=nope").unwrap(),
        ]);
        let refused = load(&run).unwrap_err().message;
        assert!(
            refused.starts_with("-c model_provider: unknown provider \"nope\"; Koda offers"),
            "{refused}"
        );
    }

    /// A mistake in a client's `config` is the client's: an invalid request that
    /// says `config`. One in the file isn't.
    #[tokio::test]
    async fn a_mistake_in_a_clients_config_is_named_as_its_own() {
        let (_dir, _db, file) = scratch().await;
        let with = |key: &str, value: Value| {
            let given = koda_config::Override::from_json(key, &value).unwrap();
            file.clone().with_client_overrides(vec![given])
        };
        for (key, value, says) in [
            (
                "model_providers.lmstudio.base_url",
                json!("http://x"),
                "config model_providers.lmstudio: unknown provider",
            ),
            (
                "model_provider",
                json!("nope"),
                "config model_provider: unknown provider",
            ),
            (
                "modle",
                json!("m"),
                "unknown configuration field `modle` in config",
            ),
            ("model_context_window", json!("wide"), "config: "),
        ] {
            let refused = load(&with(key, value)).expect_err(key);
            assert_eq!(refused.code, codes::INVALID_REQUEST, "{refused:?}");
            assert!(refused.message.starts_with(says), "{refused:?}");
            assert!(!refused.message.contains("-c "), "{refused:?}");
        }
        std::fs::write(file.path(), "model = \n").unwrap();
        let broken = load(&with("model", json!("m"))).unwrap_err();
        assert_eq!(broken.code, codes::INTERNAL_ERROR, "{broken:?}");
    }

    /// `developer_instructions` reaches the thread's config, trimmed; an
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

    /// The file fills what a thread runs with where the agent's JSON set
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
        // The thread's provider's table, not another's.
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
    /// thread flags' value, and a write it overrides says so.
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

    /// `[sandbox]` values a thread opens with stay that thread's, as
    /// each Codex thread's sandbox comes from its own config. Koda kept
    /// them process-wide: a thread opened alongside (threads open
    /// concurrently, so another's settings can land between a thread's
    /// settings and its agent) took the other's local ports and hosts.
    #[tokio::test]
    async fn a_threads_sandbox_settings_stay_in_that_thread() {
        use koda_core::agent::KodaAgent;
        let (dir, _db, file) = scratch().await;
        let with = |key: &str, value: Value| koda_config::Override::from_json(key, &value).unwrap();
        let a_file = file.clone().with_more_overrides(vec![
            with("sandbox.allow_local_binding", json!(true)),
            with(
                "sandbox.network.domains",
                json!({"only-a.example": "allow"}),
            ),
        ]);
        let mut a = KodaConfig::default_for_testing(ProviderType::LMStudio);
        let mut b = KodaConfig::default_for_testing(ProviderType::LMStudio);
        apply_settings(&mut a, &a_file.load().unwrap());
        apply_settings(&mut b, &file.load().unwrap());
        let root = dir.path().to_path_buf();
        let agent_a = KodaAgent::new(&a, root.clone(), false).await.unwrap();
        let agent_b = KodaAgent::new(&b, root, false).await.unwrap();
        assert!(agent_a.tools.sandbox_policy().net.allow_local_binding);
        assert!(!agent_b.tools.sandbox_policy().net.allow_local_binding);
        assert_eq!(a.network_domains.0, vec!["only-a.example".to_string()]);
        assert!(b.network_domains.0.is_empty());
    }

    /// "Don't ask again" saves the host in the file with what the file
    /// already had, not with the hosts a thread's `config` map added,
    /// which belong to that thread.
    #[tokio::test]
    async fn dont_ask_again_saves_only_the_files_hosts() {
        let (_dir, _db, file) = scratch().await;
        std::fs::write(
            file.path(),
            "[sandbox.network.domains]\n\"mine.example\" = \"allow\"\n",
        )
        .unwrap();
        let thread_file = file.clone().with_more_overrides(vec![
            koda_config::Override::from_json(
                "sandbox.network.domains",
                &json!({"mine.example": "allow", "thread-only.example": "allow"}),
            )
            .unwrap(),
        ]);
        save_host(&thread_file, "saved.example", true).unwrap();
        let saved = ConfigFile::new(file.path()).load().unwrap();
        let mut hosts: Vec<_> = saved
            .config
            .sandbox
            .network
            .domains
            .keys()
            .cloned()
            .collect();
        hosts.sort();
        assert_eq!(hosts, ["mine.example", "saved.example"]);
        koda_core::network_approval::remember_hosts([]);
    }
}
