//! What a session runs with: its provider, endpoint and model, chosen at
//! `session/start` and changed with `session/settings/update`, and the
//! lists a client picks them from (`model/list`, `modelProvider/list`).
//!
//! A session's provider is fixed, as a Codex thread's is: switching
//! provider means a new session. A model is an id or an alias; an alias
//! such as `claude-opus` follows its line, so the choice is kept as made
//! and resolved again on resume: the latest model comes first.

use std::collections::BTreeMap;
use std::time::Duration;

use koda_core::config::{KodaConfig, ProviderType};
use koda_core::model_alias;
use koda_protocol::config::{
    KodaConfigValues, ModelProviderConfigValue, WebSearchApiKeyReadResponse,
};
use koda_protocol::model::{
    Model, ModelListParams, ModelListResponse, ModelProviderListResponse, ModelProviderSummary,
};
use koda_protocol::rpc::ErrorObject;
use koda_protocol::session::SessionSettings;
use koda_protocol::state::SandboxState;

use crate::session::{internal, invalid};

/// How long a provider gets to list its models.
const LIST_TIMEOUT: Duration = Duration::from_secs(10);

/// A provider, endpoint and model, as asked for. Each is optional: what's
/// missing comes from the session's earlier choice or the host's.
#[derive(Debug, Clone, Default)]
pub(crate) struct ModelChoice {
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    /// Whether the request's `config` names the mode, which a resumed
    /// session or a fork then opens in instead of its own.
    pub mode_named: bool,
}

/// The provider `id` names, by its own id (`lm-studio`, as
/// `modelProvider/list` gives them). Another name for one is refused with
/// its id, and any other with the list of ids.
pub(crate) fn provider(id: &str) -> Result<ProviderType, ErrorObject> {
    match ProviderType::from_name(id) {
        Some(ptype) if ptype.to_string() == id => Ok(ptype),
        Some(ptype) => Err(invalid(format!(
            "unknown provider {id:?}; did you mean \"{ptype}\"?"
        ))),
        None => Err(invalid(ProviderType::unknown_name(id))),
    }
}

/// Refuse an effort or thinking budget given for this run (`--effort` or
/// `-c`) that the session's Claude model doesn't
/// take: a person typed it and can fix the command. The file's and an
/// agent's are corrected at request time instead, and so are the run's for
/// sessions after the first.
pub(crate) fn check_run_reasoning(
    config: &KodaConfig,
    loaded: &koda_config::Loaded,
) -> Result<(), ErrorObject> {
    if config.provider_type != ProviderType::Anthropic {
        return Ok(());
    }
    let model = &config.model;
    if let Some(level) = loaded
        .flag_value("model_reasoning_effort")
        .and_then(|v| v.as_str())
    {
        koda_core::model_effort::check_typed(model, level).map_err(invalid)?;
    }
    // Current Claude models take effort, not a token budget; the setting
    // is for Gemini.
    if loaded.flag_value("model_thinking_budget").is_some() {
        return Err(invalid(format!(
            "{model} takes no model_thinking_budget. Use --effort with one of: {}.",
            koda_core::model_effort::LEVELS.join(", ")
        )));
    }
    Ok(())
}

/// Resolve `model` for `ptype`: an alias's id, refused if the alias is
/// another provider's, or the id as given. Returns the id and the alias.
fn resolve_model(
    model: &str,
    ptype: ProviderType,
) -> Result<(String, Option<&'static str>), ErrorObject> {
    if model == model_alias::LOCAL_ALIAS {
        return Err(invalid(
            "\"local\" names no model: list the local server's models and pick one by id",
        ));
    }
    match model_alias::resolve(model) {
        Some(resolved) if resolved.provider != ptype => Err(invalid(format!(
            "{model} is a {} model and this session uses {ptype}; a session's provider \
             doesn't change, so start a new session with that provider",
            resolved.provider
        ))),
        Some(resolved) => Ok((resolved.model_id, Some(resolved.alias))),
        None => Ok((model.to_string(), None)),
    }
}

/// Refuse `model` for `ptype` as a session would: `local`, or an alias of
/// another provider.
pub(crate) fn check_model(model: &str, ptype: ProviderType) -> Result<(), ErrorObject> {
    resolve_model(model, ptype).map(|_| ())
}

/// Fetch the live Claude ids first when `model` is an alias that follows
/// the Models API, so it resolves to its line's newest model.
async fn refresh_for(model: Option<&str>) {
    if model.is_some_and(model_alias::follows_models_api) {
        model_alias::ensure_live_claude_ids().await;
    }
}

/// Wait for the Models API when Koda's table lacks the Claude `model`: only
/// the API may know its effort levels, and a request sent before it answered
/// would carry another effort than the ones after. Once per run, 5 s at most.
async fn learn_levels(model: &str, ptype: ProviderType) {
    if ptype == ProviderType::Anthropic
        && model.starts_with("claude-")
        && koda_core::model_effort::lookup(model).is_none()
    {
        model_alias::ensure_live_claude_ids().await;
    }
}

/// Refuse to take a stored session of `provider` from the address it ran on,
/// `stored`, to `url`, when that would send the provider's key to a host that
/// isn't its own: nobody named the provider for that address. Another path on
/// the server it ran on is no other address.
pub(crate) fn check_moved(
    provider: &str,
    stored: Option<&str>,
    url: &str,
) -> Result<(), ErrorObject> {
    let keeps_key_home = ProviderType::from_name(provider)
        .is_none_or(|p| !p.requires_api_key() || p == ProviderType::from_url(url));
    let same_server =
        stored.is_some_and(|stored| koda_core::provider_catalog::same_server(stored, url));
    if keeps_key_home || same_server {
        return Ok(());
    }
    Err(invalid(format!(
        "this session runs on {provider}, and this address isn't known as {provider}'s. Go on in \
         a copy that names the provider, too. To send your {provider} key there: koda fork <id> \
         --provider {provider} --base-url <address>. For a server of your own, name its kind \
         there instead, such as --provider llama-cpp, and the model"
    )))
}

/// Where a session on `ptype` that names no endpoint goes: the one the config
/// file gives the provider, else the host's for its own provider, else the
/// provider's default.
fn endpoint(
    ptype: ProviderType,
    host: &KodaConfig,
    endpoints: &BTreeMap<String, ModelProviderConfigValue>,
) -> String {
    endpoints
        .get(&ptype.to_string())
        .and_then(|p| p.base_url.clone())
        .unwrap_or_else(|| {
            if ptype == host.provider_type {
                host.base_url.clone()
            } else {
                ptype.default_base_url().to_string()
            }
        })
}

/// Apply `choice` to `config`, for a session that starts or resumes. A
/// provider can be named, or picked by an alias (`claude-opus` picks
/// Anthropic); a provider without a model gets its default, which is kept
/// as its line's alias when it is that line's newest. Without a named
/// endpoint, the config file's `[model_providers.<id>] base_url` for the
/// provider is used (`endpoints`), whatever the saved provider is. Returns
/// the alias the model was chosen by, if any.
pub(crate) async fn apply_start(
    config: &mut KodaConfig,
    choice: &ModelChoice,
    endpoints: &BTreeMap<String, ModelProviderConfigValue>,
) -> Result<Option<&'static str>, ErrorObject> {
    refresh_for(choice.model.as_deref()).await;
    let by_alias = choice
        .model
        .as_deref()
        .filter(|m| *m != model_alias::LOCAL_ALIAS)
        .and_then(model_alias::resolve);
    let ptype = match (&choice.provider, &choice.base_url, &by_alias) {
        (Some(id), _, _) => provider(id)?,
        // An endpoint names its provider, as `--base-url` does. An alias of
        // another's doesn't send that one's key there.
        (None, Some(url), alias) => {
            let named = ProviderType::from_url(url);
            if let Some(other) = alias.as_ref().filter(|a| a.provider != named) {
                return Err(invalid(format!(
                    "{} is a model of {id}, and this address isn't known as {id}'s. To send \
                     your {id} key there, name the provider: --provider {id}",
                    other.alias,
                    id = other.provider
                )));
            }
            named
        }
        (None, None, Some(resolved)) => resolved.provider,
        (None, None, None) => config.provider_type,
    };
    let base_url = match &choice.base_url {
        Some(url) => url.clone(),
        None => endpoint(ptype, config, endpoints),
    };
    let (model, alias) = match &choice.model {
        Some(model) => resolve_model(model, ptype)?,
        // The host's, which an agent's file can name by an alias.
        None if ptype == config.provider_type => match model_alias::resolve(&config.model) {
            Some(_) if config.model != model_alias::LOCAL_ALIAS => {
                refresh_for(Some(&config.model)).await;
                resolve_model(&config.model, ptype)?
            }
            _ => (
                config.model.clone(),
                model_alias::following_alias(&config.model),
            ),
        },
        None => {
            let default = ptype.default_model().to_string();
            match model_alias::following_alias(&default) {
                Some(alias) => {
                    refresh_for(Some(alias)).await;
                    resolve_model(alias, ptype)?
                }
                None => (default, None),
            }
        }
    };
    learn_levels(&model, ptype).await;
    // Nothing changed: the window the host was given stands.
    if ptype == config.provider_type && base_url == config.base_url && model == config.model {
        return Ok(alias);
    }
    config.provider_type = ptype;
    config.base_url = base_url;
    config.model = model.clone();
    config.model_settings.model = model;
    config.recalculate_model_derived();
    Ok(alias)
}

/// What `session/settings/update` would change, checked without applying
/// it: an alias of another provider, or an effort the model doesn't take
/// on Anthropic, is refused. Returns the model's id and alias when it
/// changes.
pub(crate) fn check_update(
    config: &KodaConfig,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<Option<(String, Option<&'static str>)>, ErrorObject> {
    let next = model
        .map(|m| resolve_model(m, config.provider_type))
        .transpose()?;
    if let Some(level) = effort
        && config.provider_type == ProviderType::Anthropic
    {
        let target = next.as_ref().map_or(config.model.as_str(), |(id, _)| id);
        koda_core::model_effort::check_typed(target, level).map_err(invalid)?;
    }
    Ok(next)
}

/// Resolve an update's model again, with the live Claude ids fetched, for
/// applying it once it has passed [`check_update`].
pub(crate) async fn resolve_update(
    config: &KodaConfig,
    model: &str,
) -> Result<(String, Option<&'static str>), ErrorObject> {
    refresh_for(Some(model)).await;
    let resolved = resolve_model(model, config.provider_type)?;
    learn_levels(&resolved.0, config.provider_type).await;
    Ok(resolved)
}

/// The settings a session reports.
pub(crate) fn report(
    config: &KodaConfig,
    alias: Option<&str>,
    mode: koda_core::trust::TrustMode,
) -> SessionSettings {
    SessionSettings {
        model: config.model.clone(),
        alias: alias.map(str::to_string),
        model_provider: config.provider_type.to_string(),
        base_url: config.base_url.clone(),
        context_window: config.max_context_tokens as u64,
        effort: koda_core::model_effort::sent(
            &config.provider_type.to_string(),
            &config.model,
            config.model_settings.reasoning_effort.as_deref(),
        ),
        mode,
    }
}

/// `model/list`: the provider's aliases, then the models it lists that no
/// alias names. For Anthropic that is the newest model of each line. A
/// provider that can't be reached lists only its aliases. It is asked at the
/// [`endpoint`] a session on it would use, unless the request names one.
pub(crate) async fn list_models(
    host: &KodaConfig,
    endpoints: &BTreeMap<String, ModelProviderConfigValue>,
    params: ModelListParams,
) -> Result<ModelListResponse, ErrorObject> {
    let ptype = match (&params.model_provider, &params.base_url) {
        (Some(id), _) => provider(id)?,
        // As for a session: the host's own provider's key isn't for it.
        (None, Some(url)) => ProviderType::from_url(url),
        (None, None) => host.provider_type,
    };
    let mut config = host.clone();
    config.provider_type = ptype;
    config.base_url = match params.base_url {
        Some(url) => url,
        None => endpoint(ptype, host, endpoints),
    };
    // First, since Anthropic's answer also moves the aliases to the newest
    // models, which the list below names.
    let listed = tokio::time::timeout(
        LIST_TIMEOUT,
        koda_core::providers::create_provider(&config.provider_settings()).list_models(),
    )
    .await;
    let mut data: Vec<Model> = model_alias::all()
        .into_iter()
        .filter(|a| a.provider == ptype && a.alias != model_alias::LOCAL_ALIAS)
        .map(|a| Model {
            alias: Some(a.alias.to_string()),
            ..Model::named(a.model_id)
        })
        .collect();
    match listed {
        Ok(Ok(models)) => {
            for model in models {
                match data.iter_mut().find(|m| m.id == model.id) {
                    Some(known) => known.display_name = model.display_name,
                    None => data.push(Model {
                        display_name: model.display_name,
                        ..Model::named(model.id)
                    }),
                }
            }
        }
        Ok(Err(e)) => tracing::info!("model/list: {ptype} listed nothing: {e:#}"),
        Err(_) => tracing::info!("model/list: {ptype} didn't answer in {LIST_TIMEOUT:?}"),
    }
    // What each takes, and which a new session gets: the host's model for
    // its own provider, else the provider's default.
    let default = if ptype == host.provider_type {
        host.model.clone()
    } else {
        ptype.default_model().to_string()
    };
    for model in &mut data {
        if ptype == ProviderType::Anthropic {
            set_efforts(model);
            // As last heard, when the list didn't answer this time.
            if model.display_name.is_none() {
                model.display_name = model_alias::display_name(&model.id).map(str::to_string);
            }
        }
    }
    if let Some(model) = data
        .iter_mut()
        .find(|m| m.id == default || m.alias.as_deref() == Some(default.as_str()))
    {
        model.is_default = true;
    }
    Ok(ModelListResponse { data })
}

/// The effort levels a Claude `model` takes, and the one sent when none is
/// chosen; no default for a model Koda's table lacks, since none is sent.
fn set_efforts(model: &mut Model) {
    model.supported_reasoning_efforts = koda_core::model_effort::levels(&model.id)
        .unwrap_or_default()
        .iter()
        .map(|level| level.to_string())
        .collect();
    model.default_reasoning_effort =
        koda_core::model_effort::applied(&model.id, None).map(str::to_string);
}

/// `modelProvider/list`: every provider Koda offers, with whether a key is
/// set for it (from the environment, where stored keys are put at start).
pub(crate) fn list_providers(host: &KodaConfig) -> ModelProviderListResponse {
    ModelProviderListResponse {
        data: ProviderType::OFFERED
            .iter()
            .map(|p| ModelProviderSummary {
                id: p.to_string(),
                name: p.display_name().to_string(),
                base_url: p.default_base_url().to_string(),
                requires_api_key: p.requires_api_key(),
                has_api_key: koda_core::runtime_env::get(p.env_key_name())
                    .is_some_and(|k| !k.is_empty()),
                env_key: p.env_key_name().to_string(),
            })
            .collect(),
        default_provider_id: host.provider_type.to_string(),
    }
}

// ── The saved choice (config) ───────────────────────────────────────────

/// A new session's choice with the config file's filling in what the
/// client didn't name: what's named always wins, and a named provider or
/// endpoint takes the saved model only when it's the saved provider, since
/// a model id belongs to its provider. Endpoints are per provider and
/// applied in [`apply_start`], once the provider is known.
pub(crate) fn with_saved(mut choice: ModelChoice, saved: &KodaConfigValues) -> ModelChoice {
    let Some(saved_provider) = saved.model_provider.clone() else {
        return choice;
    };
    // A provider is named by its id, an endpoint, or a model alias, which
    // picks its own provider (`claude-haiku` picks Anthropic).
    let named = match (&choice.provider, &choice.base_url) {
        (Some(id), _) => Some(id.clone()),
        (None, Some(url)) => Some(ProviderType::from_url(url).to_string()),
        (None, None) => choice
            .model
            .as_deref()
            .filter(|m| *m != model_alias::LOCAL_ALIAS)
            .and_then(model_alias::resolve)
            .map(|alias| alias.provider.to_string()),
    };
    match named {
        Some(named) if named != saved_provider => return choice,
        Some(_) => {}
        None => choice.provider = Some(saved_provider),
    }
    choice.model = choice.model.or_else(|| saved.model.clone());
    choice
}

// ── API keys ────────────────────────────────────────────────────────────

/// `modelProvider/apiKey/set`: store the key and put it where this host's
/// sessions read it. A key in the environment Koda started with is
/// replaced for this run, as the TUI's key wizard did.
pub(crate) async fn set_api_key(
    db: &koda_state::db::Database,
    provider_id: &str,
    key: &str,
) -> Result<(), ErrorObject> {
    let ptype = provider(provider_id)?;
    if !ptype.requires_api_key() {
        return Err(invalid(format!("{ptype} takes no API key")));
    }
    store_key(db, ptype.env_key_name(), key).await
}

/// Store `key` under `env` and make it this run's.
async fn store_key(db: &koda_state::db::Database, env: &str, key: &str) -> Result<(), ErrorObject> {
    if key.trim().is_empty() {
        return Err(invalid("the key is empty"));
    }
    koda_core::keystore::set_key(db, env, key.trim())
        .await
        .map_err(|e| internal(format!("couldn't store the key: {e:#}")))?;
    koda_core::runtime_env::set(env, key.trim());
    Ok(())
}

/// `modelProvider/apiKey/remove`: forget the stored key. It leaves this
/// run's environment only when it came from the store; one from the shell
/// Koda started in stays.
pub(crate) async fn remove_api_key(
    db: &koda_state::db::Database,
    provider_id: &str,
) -> Result<(), ErrorObject> {
    let ptype = provider(provider_id)?;
    forget_key(db, ptype.env_key_name()).await
}

/// Forget the key stored under `env`, and take it out of this run's
/// environment when it came from the store.
async fn forget_key(db: &koda_state::db::Database, env: &str) -> Result<(), ErrorObject> {
    let stored = koda_core::keystore::get_key(db, env)
        .await
        .map_err(|e| internal(format!("couldn't read the key: {e:#}")))?;
    koda_core::keystore::remove_key(db, env)
        .await
        .map_err(|e| internal(format!("couldn't remove the key: {e:#}")))?;
    if stored.is_some() && stored == koda_core::runtime_env::get(env) {
        koda_core::runtime_env::remove(env);
    }
    Ok(())
}

/// `webSearch/apiKey/read`: whether `WebSearch` has a Brave Search key,
/// from the environment, where stored keys are put at start.
pub(crate) fn web_search_key() -> WebSearchApiKeyReadResponse {
    let env = koda_core::tools::web_search::BRAVE_KEY_ENV;
    WebSearchApiKeyReadResponse {
        name: "Brave Search".to_string(),
        env_key: env.to_string(),
        has_api_key: koda_core::runtime_env::get(env).is_some_and(|k| !k.is_empty()),
    }
}

/// `webSearch/apiKey/set`: store the Brave Search key, as a provider's
/// key is stored. `WebSearch` reads it at each search, so open sessions
/// use it from their next one.
pub(crate) async fn set_web_search_key(
    db: &koda_state::db::Database,
    key: &str,
) -> Result<(), ErrorObject> {
    store_key(db, koda_core::tools::web_search::BRAVE_KEY_ENV, key).await
}

/// `webSearch/apiKey/remove`: forget the stored Brave Search key. One
/// from the shell Koda started in stays.
pub(crate) async fn remove_web_search_key(
    db: &koda_state::db::Database,
) -> Result<(), ErrorObject> {
    forget_key(db, koda_core::tools::web_search::BRAVE_KEY_ENV).await
}

/// A local server's model when the choice is `auto-detect`: its first
/// listed one. The id stays when the server lists none or can't be reached.
pub(crate) async fn detect_model(config: &mut KodaConfig) {
    if config.model != "auto-detect" {
        return;
    }
    let listed = tokio::time::timeout(
        LIST_TIMEOUT,
        koda_core::providers::create_provider(&config.provider_settings()).list_models(),
    )
    .await;
    if let Ok(Ok(models)) = listed
        && let Some(first) = models.first()
    {
        config.model = first.id.clone();
        config.model_settings.model = first.id.clone();
        config.recalculate_model_derived();
        tracing::info!("auto-detected model: {}", config.model);
    }
}

// ── The sandbox ─────────────────────────────────────────────────────────

/// This machine's sandbox, as `state/read` reports it. The check may start
/// a process, so callers run it off the async threads.
pub(crate) fn probe_sandbox() -> SandboxState {
    let report = koda_core::sandbox::dependency_report();
    SandboxState {
        backend: report.backend.to_string(),
        available: report.available,
        setup_hint: (!report.available).then(|| koda_core::sandbox::setup_hint(report.backend)),
        reason: report.reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved_lm_studio() -> KodaConfigValues {
        KodaConfigValues {
            model: Some("saved-model".into()),
            model_provider: Some("lm-studio".into()),
            model_providers: BTreeMap::from([(
                "lm-studio".into(),
                ModelProviderConfigValue {
                    base_url: Some("http://127.0.0.1:1234/v1".into()),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        }
    }

    fn choice(provider: Option<&str>, base_url: Option<&str>, model: Option<&str>) -> ModelChoice {
        ModelChoice {
            provider: provider.map(str::to_string),
            base_url: base_url.map(str::to_string),
            model: model.map(str::to_string),
            mode_named: false,
        }
    }

    // The model rules the TUI kept since #1408 (`apply_last_provider`), now
    // the host's. Endpoints are per provider since config.toml (CF-1b).

    #[test]
    fn nothing_named_restores_the_saved_choice() {
        let got = with_saved(ModelChoice::default(), &saved_lm_studio());
        assert_eq!(got.provider.as_deref(), Some("lm-studio"));
        assert_eq!(got.base_url, None, "endpoints apply in apply_start");
        assert_eq!(got.model.as_deref(), Some("saved-model"));
    }

    #[test]
    fn a_named_model_keeps_the_saved_provider() {
        let got = with_saved(choice(None, None, Some("named")), &saved_lm_studio());
        assert_eq!(got.provider.as_deref(), Some("lm-studio"));
        assert_eq!(got.model.as_deref(), Some("named"));
    }

    #[test]
    fn another_named_provider_takes_nothing_saved() {
        let got = with_saved(choice(Some("anthropic"), None, None), &saved_lm_studio());
        assert_eq!(got.provider.as_deref(), Some("anthropic"));
        assert_eq!(got.base_url, None);
        assert_eq!(got.model, None);
    }

    #[test]
    fn the_saved_provider_named_keeps_its_saved_model() {
        let got = with_saved(choice(Some("lm-studio"), None, None), &saved_lm_studio());
        assert_eq!(got.model.as_deref(), Some("saved-model"));
    }

    #[test]
    fn a_named_endpoint_is_kept_and_takes_the_saved_model_for_its_provider() {
        // localhost:1234 reads as LM Studio, the saved provider.
        let got = with_saved(
            choice(None, Some("http://localhost:1234/v1"), None),
            &saved_lm_studio(),
        );
        assert_eq!(got.base_url.as_deref(), Some("http://localhost:1234/v1"));
        assert_eq!(got.model.as_deref(), Some("saved-model"));
        // An Anthropic URL is another provider: nothing saved applies.
        let got = with_saved(
            choice(None, Some("https://api.anthropic.com"), None),
            &saved_lm_studio(),
        );
        assert_eq!(got.model, None);
    }

    /// A provider's endpoint from the config file applies whenever a new
    /// session runs on it and names none, whichever provider is saved.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_configured_endpoint_applies_to_its_provider() {
        let endpoints = saved_lm_studio().model_providers;
        let host = KodaConfig::default_for_testing(ProviderType::Anthropic);

        let mut config = host.clone();
        apply_start(
            &mut config,
            &choice(Some("lm-studio"), None, Some("m")),
            &endpoints,
        )
        .await
        .unwrap();
        assert_eq!(config.base_url, "http://127.0.0.1:1234/v1");

        // A named endpoint wins.
        let mut config = host.clone();
        apply_start(
            &mut config,
            &choice(
                Some("lm-studio"),
                Some("http://10.0.0.2:1234/v1"),
                Some("m"),
            ),
            &endpoints,
        )
        .await
        .unwrap();
        assert_eq!(config.base_url, "http://10.0.0.2:1234/v1");

        // One under another name for the provider isn't its own.
        let misnamed = BTreeMap::from([("lmstudio".into(), endpoints["lm-studio"].clone())]);
        let mut config = host.clone();
        apply_start(
            &mut config,
            &choice(Some("lm-studio"), None, Some("m")),
            &misnamed,
        )
        .await
        .unwrap();
        assert_eq!(config.base_url, ProviderType::LMStudio.default_base_url());

        // Another provider with none configured gets its default.
        let mut config = host.clone();
        apply_start(
            &mut config,
            &choice(Some("ollama"), None, Some("m")),
            &endpoints,
        )
        .await
        .unwrap();
        assert_eq!(config.base_url, ProviderType::Ollama.default_base_url());
    }

    /// A session that runs as an agent whose file names its model by an alias
    /// runs on the model. Another provider's alias is refused.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_agents_own_model_can_be_an_alias() {
        for (ptype, runs_on) in [
            (ProviderType::Gemini, Some("gemini-flash-latest")),
            (ProviderType::LMStudio, None),
        ] {
            let mut config = KodaConfig::default_for_testing(ptype);
            config.model = "gemini-flash".into();
            let got = apply_start(&mut config, &choice(None, None, None), &BTreeMap::new()).await;
            match runs_on {
                Some(model) => {
                    assert_eq!(got.unwrap(), Some("gemini-flash"));
                    assert_eq!(config.model, model);
                    assert_eq!(config.model_settings.model, model);
                }
                None => {
                    let why = got.unwrap_err().message;
                    assert!(why.contains("gemini-flash is a gemini model"), "{why}");
                }
            }
        }
    }

    /// A provider's models are listed from the endpoint a session started on
    /// it uses, whichever provider is the host's. An address given alone names
    /// its provider: this one isn't Anthropic's, so its key and models stay out.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_configured_endpoint_is_asked_for_its_models() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut asked = [0u8; 4096];
                let read = stream.read(&mut asked).await.unwrap();
                assert!(asked[..read].starts_with(b"GET /v1/models "));
                let body =
                    r#"{"data":[{"id":"mine"},{"id":"text-embedding-nomic-embed-text-v1.5"}]}"#;
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all((head + body).as_bytes()).await.unwrap();
            }
        });

        let host = KodaConfig::default_for_testing(ProviderType::Anthropic);
        let endpoints = BTreeMap::from([(
            "llama-cpp".to_string(),
            ModelProviderConfigValue {
                base_url: Some(url.clone()),
                ..Default::default()
            },
        )]);
        for (model_provider, base_url) in [(Some("llama-cpp".into()), None), (None, Some(url))] {
            let params = ModelListParams {
                model_provider,
                base_url,
            };
            let listed = list_models(&host, &endpoints, params.clone())
                .await
                .unwrap();
            let ids: Vec<&str> = listed.data.iter().map(|m| m.id.as_str()).collect();
            assert_eq!(ids, ["mine"], "and no model that can't chat: {params:?}");
        }
    }

    /// A provider's key goes to an address only if the address is the
    /// provider's or the provider is named with it: neither an alias nor a
    /// stored session's provider sends it to another.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_address_gets_the_key_of_a_provider_named_with_it() {
        let gateway = "http://gateway.invalid/v1";
        for (provider, url, refused) in [
            (None, gateway, true),
            (None, "https://openrouter.ai/api/v1", true),
            (Some("gemini"), gateway, false),
            (None, "https://generativelanguage.googleapis.com", false),
        ] {
            let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
            let choice = choice(provider, Some(url), Some("gemini-flash"));
            let got = apply_start(&mut config, &choice, &BTreeMap::new()).await;
            match got {
                Err(e) => {
                    assert!(refused, "{provider:?} {url}: {e:?}");
                    assert!(e.message.contains("--provider gemini"), "{e:?}");
                }
                Ok(_) => {
                    assert!(!refused, "{provider:?} {url}");
                    assert_eq!(config.provider_type, ProviderType::Gemini, "{url}");
                }
            }
        }

        for (provider, url, refused) in [
            ("openai", "http://other.invalid/v1", true),
            ("openai", "http://gateway.invalid:8443/v1", true),
            ("openai", "https://gateway.invalid/v1", true),
            // Where it ran, the provider's own, or a server without a key.
            ("openai", gateway, false),
            ("openai", "http://gateway.invalid:80/v1/", false),
            ("openai", "https://api.openai.com/v1", false),
            ("llama-cpp", "http://other.invalid/v1", false),
        ] {
            let got = check_moved(provider, Some(gateway), url);
            assert_eq!(got.is_err(), refused, "{provider} {url}: {got:?}");
        }
    }

    /// `koda exec --model claude-haiku` runs Anthropic's Haiku whatever
    /// provider is saved: an alias names its provider.
    #[test]
    fn a_model_alias_names_its_provider() {
        let got = with_saved(choice(None, None, Some("claude-haiku")), &saved_lm_studio());
        assert_eq!(got.provider, None, "the alias picks it in apply_start");
        assert_eq!(got.model.as_deref(), Some("claude-haiku"));
    }

    #[test]
    fn an_unknown_provider_is_refused_with_the_list() {
        assert_eq!(provider("lm-studio").unwrap(), ProviderType::LMStudio);
        let err = provider("lmstudio").unwrap_err();
        assert!(
            err.message.contains("unknown provider \"lmstudio\""),
            "{err:?}"
        );
        assert!(err.message.contains("lm-studio"), "{err:?}");
    }

    /// `--effort` and `-c model_thinking_budget` are checked against the session's
    /// Claude model; the file's own values aren't.
    #[test]
    fn a_run_effort_or_budget_the_claude_model_doesnt_take_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let load = |flags: &[&str]| {
            koda_config::ConfigFile::in_dir(dir.path())
                .with_overrides(
                    flags
                        .iter()
                        .map(|f| koda_config::parse_override(f).unwrap())
                        .collect(),
                )
                .load()
                .unwrap()
        };
        let mut claude = KodaConfig::default_for_testing(ProviderType::Anthropic);
        claude.model = "claude-opus-5-5".to_string();
        assert!(check_run_reasoning(&claude, &load(&["model_reasoning_effort=high"])).is_ok());
        let err =
            check_run_reasoning(&claude, &load(&["model_reasoning_effort=extreme"])).unwrap_err();
        assert!(err.message.contains("extreme"), "{err:?}");
        let err = check_run_reasoning(&claude, &load(&["model_thinking_budget=2048"])).unwrap_err();
        assert!(err.message.contains("--effort"), "{err:?}");
        // Another provider takes them as given.
        let gemini = KodaConfig::default_for_testing(ProviderType::Gemini);
        assert!(check_run_reasoning(&gemini, &load(&["model_thinking_budget=2048"])).is_ok());
        // The file's budget isn't the run's.
        std::fs::write(
            dir.path().join("config.toml"),
            "model_thinking_budget = 2048\n",
        )
        .unwrap();
        assert!(check_run_reasoning(&claude, &load(&[])).is_ok());
    }

    /// `model/list` offers levels for a Claude model Koda's table lacks, so
    /// a client can choose one, and names no default for it.
    #[test]
    fn a_claude_model_koda_doesnt_know_is_listed_with_its_efforts() {
        for (id, efforts, default) in [
            ("claude-opus-9", 5, None),
            ("claude-opus-5-6", 5, Some("medium")),
            ("claude-haiku-4-5-20251001", 0, None),
        ] {
            let mut model = Model::named(id);
            set_efforts(&mut model);
            assert_eq!(model.supported_reasoning_efforts.len(), efforts, "{id}");
            assert_eq!(model.default_reasoning_effort.as_deref(), default, "{id}");
        }
    }

    #[test]
    fn nothing_saved_leaves_the_choice_alone() {
        let named = choice(None, None, Some("m"));
        let got = with_saved(named.clone(), &KodaConfigValues::default());
        assert_eq!(got.model, named.model);
        assert_eq!(got.provider, None);
    }
}
