//! What the Mac's own apps keep, for threads to read: which of them the user
//! turned on, whether macOS lets Koda read them, and the question to the user
//! before a thread does. Koda's own: Codex and Claude Code reach calendars and
//! mail through accounts on the network.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// An app of the Mac's that Koda can read.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum MacApp {
    /// Calendar: the events of the calendars the user picked.
    Calendar,
}

/// What the user is asked before a thread first reads one of these apps: on
/// `item/toolCall/requestApproval`. One question for all that are on.
/// `acceptForSession` lets this thread read them from now on, until its model runs
/// farther away than now ([`ModelPlace`]), and `acceptAlways` every thread, on any
/// model. Only the user answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MacAppsRequest {
    /// The apps that are on, each with what of it can be read.
    pub apps: Vec<MacAppScope>,
    /// Why, in the model's words.
    pub reason: String,
    /// The model that will read it, by its id.
    pub model: String,
    /// That model's provider, by its id.
    pub model_provider: String,
    /// Where that model runs, and so where the text goes.
    pub place: ModelPlace,
    /// The host it goes to, where that isn't the provider's own: a proxy, or a
    /// server of someone else's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

/// An app, and what of it threads can read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MacAppScope {
    /// The app.
    pub app: MacApp,
    /// The calendars the user picked, by name.
    pub names: Vec<String>,
}

/// What a call read from one of these apps, on its item: for a client to say how
/// much, and where it went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MacAppReading {
    /// The app.
    pub app: MacApp,
    /// The calendars it read, by name: not those that aren't on the Mac now.
    pub names: Vec<String>,
    /// How many events the model was given.
    pub count: usize,
    /// The first day it looked at, such as `2026-01-05`.
    pub from: String,
    /// The last day.
    pub to: String,
    /// The provider of the model that read it, by its id.
    pub model_provider: String,
    /// Where that model runs, and so where the text goes.
    pub place: ModelPlace,
    /// The host it goes to, where that isn't the provider's own: a proxy, or a
    /// server of someone else's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

/// Where a model runs, the farther ones later.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum ModelPlace {
    /// On the computer Koda runs on.
    ThisComputer,
    /// On another one that the user named, in their own network.
    Network,
    /// With its provider.
    Provider,
}

/// Whether macOS lets Koda read an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum MacAppAccess {
    /// It does.
    Granted,
    /// It hasn't asked the user yet.
    NotAsked,
    /// The user said no, or the computer's administrator did. Only System
    /// Settings changes it.
    Refused,
}

/// `macApps/read`: takes nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MacAppsReadParams {}

/// `macApps/access/request`: have macOS ask the user whether Koda may read an
/// app. Answered once they have; at once if they were asked before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MacAppsAccessRequestParams {
    /// The app.
    pub app: MacApp,
}

/// The Mac's apps as Settings shows them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MacAppsResponse {
    /// Whether this Koda can read them at all: it is a Mac.
    pub supported: bool,
    /// Whether a thread asks the user before it first reads them.
    pub ask: bool,
    /// Calendar.
    pub calendar: CalendarState,
}

/// Calendar, as Settings shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CalendarState {
    /// Whether the user turned it on.
    pub enabled: bool,
    /// Whether macOS lets Koda read it.
    pub access: MacAppAccess,
    /// The Mac's calendars, once macOS lets Koda read them.
    pub calendars: Vec<CalendarEntry>,
    /// Why they couldn't be read, if they couldn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A calendar on the Mac.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CalendarEntry {
    /// The Mac's own name for it, which no other calendar has; empty for one that
    /// `missing` says isn't there and that the user wrote down without it.
    pub id: String,
    /// Its name, which another calendar can have too.
    pub name: String,
    /// The account it is in, such as `iCloud`; empty for none.
    pub account: String,
    /// Whether the user lets threads read it.
    pub chosen: bool,
    /// Picked, but not on the Mac now, as when its account is signed out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
}
