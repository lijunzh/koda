//! What the Mac's own apps keep, for a thread to read: Calendar's events, and what
//! came in Mail and Messages.
//!
//! **Who decides.** The user turns an app on and picks the calendars and the mail
//! accounts, in Koda's own config (`[mac_apps]`); macOS asks them once whether
//! Koda may read it at all. A thread then asks before it first reads one: a question about
//! that app alone, which only a person answers, in every mode, as with a closed
//! folder ([`crate::closed_folders`]). They can turn that question off.
//!
//! **What holds it.** The apps' data is read by a small program of its own, to
//! which macOS gave the permission. So neither Koda nor a command that a thread
//! runs has it. That program is the host's, which a thread reaches through
//! [`MacApps`]. What it reads goes to the model as data
//! ([`crate::untrusted`]), since anyone can send an invitation.

use async_trait::async_trait;
use koda_protocol::mac_apps::{MacApp, MacAppsRequest, ModelPlace};

/// An app that is on, and what of it threads can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacAppScope {
    /// The app.
    pub app: MacApp,
    /// The calendars or mail accounts the user picked, by name; none for Messages,
    /// which is read whole.
    pub names: Vec<String>,
    /// Whether the user is still to be asked for this thread and its model.
    pub ask: bool,
}

/// The apps that a thread can read, asked anew for each turn and call, so that a
/// change in Settings holds from the next one on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Readable {
    /// The apps that are on, each with what of it.
    pub apps: Vec<MacAppScope>,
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

/// An email that came to the user.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Email {
    /// The Mac's number for it.
    pub id: i64,
    /// The name of who wrote it.
    pub from: String,
    /// Their address.
    pub address: String,
    /// What it is about.
    pub subject: String,
    /// When it came: `2026-01-05T08:00:00-06:00`.
    pub date: String,
    /// Whether the user has opened it.
    pub read: bool,
    /// Whether the user answered it, or wrote later in the same conversation.
    pub answered: bool,
    /// Whether it is in the inbox still, and not put away or kept out of it by a rule.
    pub inbox: bool,
    /// How it begins, where Mail has noted that.
    pub beginning: String,
    /// What opens it in Mail; empty for none.
    pub link: String,
}

/// Which emails to find.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sought {
    /// The first day they came, as `2026-01-05`.
    pub from: String,
    /// The last day, that one included.
    pub to: String,
    /// Words that are all in the sender, the subject or the beginning.
    pub search: Option<String>,
    /// Only those that the user hasn't answered.
    pub unanswered: bool,
    /// Only those that the user hasn't opened.
    pub unread: bool,
    /// Only those that are in an inbox.
    pub inbox: bool,
}

/// What a look through the mail found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailRead {
    /// The emails, newest first; of very many, only the newest.
    pub emails: Vec<Email>,
    /// How many there are.
    pub total: usize,
    /// The accounts they came to, by name: also those with none.
    pub names: Vec<String>,
    /// The accounts that the user picked and that aren't in Mail now.
    pub missing: Vec<String>,
}

/// An email whole.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmailText {
    /// The Mac's number for it.
    pub id: i64,
    /// Who wrote it.
    pub from: String,
    /// To whom.
    pub to: String,
    /// When it was sent, as it says itself.
    pub date: String,
    /// What it is about.
    pub subject: String,
    /// What it says.
    pub text: String,
    /// The files that came with it, by name.
    pub attached: Vec<String>,
    /// Whether the end of a very long one isn't here.
    pub cut: bool,
}

/// What was read in Messages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessagesRead {
    /// The conversations, the latest first.
    pub conversations: Vec<Conversation>,
    /// Whether the Mac's Contacts couldn't be read: people are then told by their
    /// numbers and addresses.
    pub nameless: bool,
}

/// A conversation in Messages, with what was said on the days asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conversation {
    /// Who it is with: the group's name, or the people's.
    pub with: String,
    /// The people in it besides the user, by name or number.
    pub people: Vec<String>,
    /// Their numbers and addresses.
    pub addresses: Vec<String>,
    /// Whether it is a group's.
    pub group: bool,
    /// Whether the last word in it is the user's.
    pub answered: bool,
    /// What the user reacted with since the last word, if that isn't theirs, such as
    /// `a thumbs up`.
    pub reaction: Option<String>,
    /// Whether macOS keeps it apart, as from someone the user doesn't know.
    pub unknown_sender: bool,
    /// What opens it in Messages; empty for none.
    pub link: String,
    /// Its messages of those days, in their order.
    pub messages: Vec<Message>,
}

/// A message in a [`Conversation`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Message {
    /// Who wrote it, empty where the Mac doesn't say; `None` for the user.
    pub from: Option<String>,
    /// When: `2026-01-05T08:00:00-06:00`.
    pub date: String,
    /// What it says; empty with no file either for one that can't be read, such as
    /// a payment.
    pub text: String,
    /// How many files came with it.
    pub attached: usize,
    /// Whether it came to the user and they haven't opened it.
    pub unread: bool,
    /// What there is of reactions to it.
    pub reactions: Vec<Reaction>,
}

/// What somebody reacted to a [`Message`] with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reaction {
    /// Who, empty where the Mac doesn't say; `None` for the user.
    pub from: Option<String>,
    /// Such as `a heart`, or the emoji.
    pub with: String,
}

/// The way of one thread to the Mac's apps: the host, asked as that thread.
#[async_trait]
pub trait MacApps: Send + Sync {
    /// What the thread can read now, and whether it has to ask first, on a model
    /// that runs at `place`: a yes for one on this computer is none for one with
    /// a provider.
    async fn readable(&self, place: ModelPlace) -> Result<Readable, String>;

    /// The user said yes to `app` on a model that runs at `place`: for this
    /// thread or, with `every_thread`, for all of them and for good.
    async fn allow(&self, app: MacApp, place: ModelPlace, every_thread: bool)
    -> Result<(), String>;

    /// The user said that no thread may read `app`: turn it off, until they turn it on
    /// in Settings.
    async fn turn_off(&self, app: MacApp) -> Result<(), String>;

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

    /// The emails that `sought` is about, of the accounts in `asked`; an error if the
    /// user has changed those since.
    async fn mail(&self, asked: &Readable, sought: &Sought) -> Result<MailRead, String>;

    /// The conversations with a message from the day `from` to the day `to`, that one
    /// included, the latest first.
    async fn messages(
        &self,
        asked: &Readable,
        from: &str,
        to: &str,
    ) -> Result<MessagesRead, String>;

    /// Those of the emails `ids` that came to these accounts, and the names of the
    /// accounts.
    async fn mail_texts(
        &self,
        asked: &Readable,
        ids: &[i64],
    ) -> Result<(Vec<EmailText>, Vec<String>), String>;
}

/// The tools that read these apps, and which each reads.
pub const TOOLS: [(&str, MacApp); 4] = [
    (crate::tools::calendar::NAME, MacApp::Calendar),
    (crate::tools::mail::SEARCH, MacApp::Mail),
    (crate::tools::mail::READ, MacApp::Mail),
    (crate::tools::messages::NAME, MacApp::Messages),
];

/// The app that the tool `name` reads, if it reads one.
pub fn app_of(name: &str) -> Option<MacApp> {
    TOOLS.iter().find(|tool| tool.0 == name).map(|tool| tool.1)
}

/// The name of an app, in a sentence.
fn named(app: MacApp) -> &'static str {
    match app {
        MacApp::Calendar => "calendar",
        MacApp::Mail => "mail",
        MacApp::Messages => "messages",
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
    scope: &MacAppScope,
    reason: String,
    config: &crate::config::KodaConfig,
) -> MacAppsRequest {
    MacAppsRequest {
        app: scope.app,
        names: scope.names.clone(),
        reason,
        model: config.model.clone(),
        model_provider: config.provider_type.to_string(),
        place: place(config),
        host: other_host(config),
    }
}

/// The question in lines, for one that doesn't.
pub(crate) fn in_words(request: &MacAppsRequest) -> String {
    let what = match request.names.is_empty() {
        true => "all conversations".to_string(),
        false => request.names.join(", "),
    };
    let mut lines = vec![format!("Read the user's {}: {what}", named(request.app))];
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
