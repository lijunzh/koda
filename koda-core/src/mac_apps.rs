//! What the Mac's own apps keep, for a thread to read: today Calendar's events.
//!
//! **Who decides.** The user turns an app on and picks the calendars, in Koda's
//! own config (`[mac_apps]`); macOS asks them once whether Koda may read it at
//! all. A thread then asks before it first reads: one question for all the apps
//! that are on, which only a person answers, in every mode, as with a closed
//! folder ([`crate::closed_folders`]). They can turn that question off.
//!
//! **What holds it.** The apps' data is read by a small program of its own, to
//! which macOS gave the permission. So neither Koda nor a command that a thread
//! runs has it. That program is the host's, which a thread reaches through
//! [`MacApps`]. What it reads goes to the model as data
//! ([`crate::untrusted`]), since anyone can send an invitation.

use async_trait::async_trait;
use koda_protocol::mac_apps::{MacApp, MacAppScope, MacAppsRequest, ModelPlace};

/// The apps that a thread can read, asked anew for each turn and call, so that a
/// change in Settings holds from the next one on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Readable {
    /// The apps that are on, each with what of it.
    pub apps: Vec<MacAppScope>,
    /// Whether the user is still to be asked for this thread and its model.
    pub ask: bool,
    /// The settings these are from. The user can change them while a question
    /// waits, and a yes is for what they were asked about.
    pub settings: koda_config::MacAppsToml,
}

impl Readable {
    /// What can be read of `app`, if it is on.
    pub fn scope(&self, app: MacApp) -> Option<&MacAppScope> {
        self.apps.iter().find(|scope| scope.app == app)
    }
}

/// An event of the user's, as the Mac has it. Times are local.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CalendarEvent {
    /// What it is called.
    pub title: String,
    /// The calendar it is in, by name.
    pub calendar: String,
    /// When it starts: `2026-01-05T08:00:00-06:00`.
    pub start: String,
    /// When it ends. For one of whole days, in the last of them.
    pub end: String,
    /// Whether it takes whole days.
    pub all_day: bool,
    /// What opens it in Calendar.
    pub link: String,
    /// Where it is.
    pub location: Option<String>,
    /// What is written in it.
    pub notes: Option<String>,
    /// Who invited to it.
    pub organizer: Option<String>,
    /// Who is invited.
    pub attendees: Vec<String>,
    /// What the user answered the invitation, such as `declined`.
    pub answer: Option<String>,
    /// Whether it was called off.
    pub canceled: bool,
}

/// What a read of the calendar found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CalendarRead {
    /// The events, in their order.
    pub events: Vec<CalendarEvent>,
    /// The calendars they are from, by name: also those with none.
    pub names: Vec<String>,
    /// The calendars that the user picked and that aren't on the Mac now.
    pub missing: Vec<String>,
}

/// The way of one thread to the Mac's apps: the host, asked as that thread.
#[async_trait]
pub trait MacApps: Send + Sync {
    /// What the thread can read now, and whether it has to ask first, on a model
    /// that runs at `place`: a yes for one on this computer is none for one with
    /// a provider.
    async fn readable(&self, place: ModelPlace) -> Result<Readable, String>;

    /// The user said yes to `asked` on a model that runs at `place`: for this
    /// thread or, with `every_thread`, for all of them and for good.
    async fn allow(
        &self,
        asked: &Readable,
        place: ModelPlace,
        every_thread: bool,
    ) -> Result<(), String>;

    /// The events from the day `from` to the day `to`, that one included, of the
    /// calendars in `asked`; an error if the user has changed those since.
    /// `attended` says that somebody is there: macOS asks for its
    /// permission again after some updates of Koda.
    async fn events(
        &self,
        asked: &Readable,
        from: &str,
        to: &str,
        attended: bool,
    ) -> Result<CalendarRead, String>;
}

/// The name of an app, in a sentence.
fn named(app: MacApp) -> &'static str {
    match app {
        MacApp::Calendar => "calendar",
    }
}

/// Where the thread's model runs. Ollama passes a model whose name ends in
/// `cloud` on to its own servers.
pub(crate) fn place(config: &crate::config::KodaConfig) -> ModelPlace {
    use crate::config::ProviderType;
    let kind = &config.provider_type;
    let passed_on = *kind == ProviderType::Ollama && config.model.ends_with("cloud");
    if passed_on || !kind.runs_locally(Some(&config.base_url)) {
        ModelPlace::Provider
    } else if koda_providers::provider_catalog::is_this_computer(&config.base_url) {
        ModelPlace::ThisComputer
    } else {
        ModelPlace::Network
    }
}

/// The host the text goes to, if it leaves the user's network for another than the
/// provider's own.
pub(crate) fn other_host(config: &crate::config::KodaConfig) -> Option<String> {
    let host = |url: &str| {
        Some(
            reqwest::Url::parse(url.trim())
                .ok()?
                .host_str()?
                .to_string(),
        )
    };
    let to = host(&config.base_url)?;
    let own = host(config.provider_type.default_base_url());
    let away = place(config) == ModelPlace::Provider;
    // Ollama's own servers, reached through this computer.
    let passed_on = config.provider_type.runs_locally(Some(&config.base_url));
    (away && !passed_on && Some(&to) != own.as_ref()).then_some(to)
}

/// The question, for a client that lays it out itself.
pub(crate) fn request(
    readable: &Readable,
    reason: String,
    config: &crate::config::KodaConfig,
) -> MacAppsRequest {
    MacAppsRequest {
        apps: readable.apps.clone(),
        reason,
        model: config.model.clone(),
        model_provider: config.provider_type.to_string(),
        place: place(config),
        host: other_host(config),
    }
}

/// The question in lines, for one that doesn't.
pub(crate) fn in_words(request: &MacAppsRequest) -> String {
    let apps = request.apps.iter().map(|scope| {
        let names = scope.names.join(", ");
        format!("  {}: {names}", named(scope.app))
    });
    let mut lines = vec!["Read what the Mac's own apps keep:".to_string()];
    lines.extend(apps);
    lines.push(format!("Why: {}", request.reason));
    let place = match request.place {
        ModelPlace::ThisComputer => "on this computer".to_string(),
        ModelPlace::Network => "in your network".to_string(),
        ModelPlace::Provider => match &request.host {
            Some(host) => format!("at {host}"),
            None => format!("on {}'s servers", request.model_provider),
        },
    };
    lines.push(format!("Goes to: {}, {place}", request.model));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{KodaConfig, ProviderType};

    /// What the user is told of where their text goes has to be so.
    #[test]
    fn the_place_is_where_the_text_goes() {
        use ModelPlace::{Network, Provider, ThisComputer};
        for (kind, model, url, expected) in [
            (
                ProviderType::Ollama,
                "qwen",
                "http://localhost:11434/v1",
                ThisComputer,
            ),
            (
                ProviderType::LMStudio,
                "qwen",
                "http://127.0.0.1:1234/v1",
                ThisComputer,
            ),
            (
                ProviderType::LMStudio,
                "qwen",
                "http://[::1]:1234/v1",
                ThisComputer,
            ),
            (
                ProviderType::LMStudio,
                "qwen",
                "http://192.168.1.7:1234/v1",
                Network,
            ),
            (
                ProviderType::LMStudio,
                "qwen",
                "http://studio:1234/v1",
                Network,
            ),
            (
                ProviderType::LMStudio,
                "qwen",
                "https://llm.example.com/v1",
                Provider,
            ),
            (
                ProviderType::Ollama,
                "big:cloud",
                "http://localhost:11434/v1",
                Provider,
            ),
            (
                ProviderType::Anthropic,
                "claude",
                "https://api.anthropic.com",
                Provider,
            ),
        ] {
            let mut config = KodaConfig::default_for_testing(kind);
            config.model = model.into();
            config.base_url = url.into();
            assert_eq!(place(&config), expected, "{model} at {url}");
            let elsewhere = (url == "https://llm.example.com/v1").then_some("llm.example.com");
            assert_eq!(
                other_host(&config).as_deref(),
                elsewhere,
                "{model} at {url}"
            );
        }
    }
}
