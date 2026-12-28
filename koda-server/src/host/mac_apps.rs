//! What a thread may read of the Mac's own apps, as the host knows it: what the
//! user turned on in `config.toml` (`[mac_apps]`), the yes of each thread, and
//! the reader ([`crate::mac_apps`]). All of it is looked up anew for each call,
//! so a change in Settings holds from the next one on.
//!
//! The settings come from the host's own config, never from what a client sent
//! for one thread.

use std::sync::Weak;

use koda_config::{CalendarNameToml, MacAppsToml};
use koda_core::mac_apps::{CalendarEvent, MacApps, Readable};
use koda_protocol::config::{ConfigBatchWriteParams, ConfigEdit, MergeStrategy};
use koda_protocol::mac_apps::{
    CalendarEntry, CalendarState, MacApp, MacAppAccess, MacAppScope, MacAppsResponse,
};
use koda_state::thread_store::ThreadStore as _;

use super::Host;
use crate::mac_apps::{MacCalendar, Reader};

/// Where a thread's yes is kept: the apps it holds for.
const ALLOWED_KEY: &str = "mac_apps";

/// What the model is told where macOS doesn't let Koda read.
const NOT_LET: &str = "macOS doesn't let Koda read the calendar. The user can change that in \
     System Settings > Privacy & Security > Calendars, or from Koda's Settings > Mac apps.";
const GONE: &str = "None of the calendars that the user picked is on this Mac now. They can pick \
     others in the desktop app under Settings > Mac apps.";

/// [`MacApps`] for one thread: the host, asked as that thread.
pub(super) struct HostMacApps {
    host: Weak<Host>,
    thread_id: String,
}

impl HostMacApps {
    pub(super) fn new(host: Weak<Host>, thread_id: String) -> Self {
        Self { host, thread_id }
    }

    fn host(&self) -> Result<std::sync::Arc<Host>, String> {
        self.host
            .upgrade()
            .ok_or_else(|| "Koda is shutting down.".into())
    }
}

/// The apps that are on, each with what of it.
fn on(settings: &MacAppsToml) -> Vec<MacAppScope> {
    let calendar = &settings.calendar;
    let picked = calendar.enabled == Some(true) && !calendar.calendars.is_empty();
    let scope = || MacAppScope {
        app: MacApp::Calendar,
        names: calendar.calendars.iter().map(|c| c.name.clone()).collect(),
    };
    picked.then(scope).into_iter().collect()
}

/// Those of the Mac's `calendars` that the user `picked`: by the id or, where
/// that finds none, by the name and account if they are one calendar's alone.
fn chosen(picked: &[CalendarNameToml], calendars: &[MacCalendar]) -> Vec<MacCalendar> {
    let find = |pick: &CalendarNameToml| {
        let by_id = calendars
            .iter()
            .find(|one| pick.id.as_ref() == Some(&one.id));
        by_id.or_else(|| {
            let same = |one: &&MacCalendar| {
                one.name == pick.name && (pick.account.is_empty() || one.account == pick.account)
            };
            let mut same = calendars.iter().filter(same);
            same.next().filter(|_| same.next().is_none())
        })
    };
    let mut found: Vec<MacCalendar> = Vec::new();
    for one in picked.iter().filter_map(find) {
        if !found.contains(one) {
            found.push(one.clone());
        }
    }
    found
}

#[async_trait::async_trait]
impl MacApps for HostMacApps {
    async fn readable(&self) -> Result<Readable, String> {
        let host = self.host()?;
        if host.mac_reader.is_none() {
            return Ok(Readable::default());
        }
        let settings = host.mac_settings()?;
        let apps = on(&settings);
        if apps.is_empty() || settings.ask == Some(false) {
            return Ok(Readable { apps, ask: false });
        }
        let allowed = host.allowed(&self.thread_id).await?;
        let ask = apps.iter().any(|scope| !allowed.contains(&scope.app));
        Ok(Readable { apps, ask })
    }

    async fn allow(&self, apps: &[MacApp], every_thread: bool) -> Result<(), String> {
        let host = self.host()?;
        // In this thread too: asked again later, it keeps its yes.
        let mut allowed = host.allowed(&self.thread_id).await?;
        allowed.extend(apps);
        allowed.sort();
        allowed.dedup();
        let kept = serde_json::to_string(&allowed).map_err(|e| e.to_string())?;
        let db = &host.context.db;
        let kept = db.set_metadata(&self.thread_id, ALLOWED_KEY, &kept).await;
        kept.map_err(|e| format!("{e:#}"))?;
        if every_thread {
            let edit = ConfigEdit {
                key_path: "mac_apps.ask".into(),
                value: false.into(),
                merge_strategy: MergeStrategy::Replace,
            };
            let change = ConfigBatchWriteParams {
                edits: vec![edit],
                expected_version: None,
            };
            let file = koda_config::ConfigFile::new(host.context.config_file.path());
            crate::config_file::write(&file, change).map_err(|e| e.message)?;
        }
        Ok(())
    }

    async fn events(
        &self,
        from: &str,
        to: &str,
        attended: bool,
    ) -> Result<Vec<CalendarEvent>, String> {
        let host = self.host()?;
        let reader = host.mac_reader.as_ref().ok_or(NOT_LET)?;
        let picked = host.mac_settings()?.calendar.calendars;
        let (mut access, mut calendars) = reader.calendars(false).await?;
        if access == MacAppAccess::NotAsked && attended {
            (access, calendars) = reader.calendars(true).await?;
        }
        if access != MacAppAccess::Granted {
            return Err(NOT_LET.into());
        }
        let calendars = chosen(&picked, &calendars);
        if calendars.is_empty() {
            return Err(GONE.into());
        }
        reader.events(&calendars, from, to).await
    }
}

impl Host {
    fn mac_settings(&self) -> Result<MacAppsToml, String> {
        let loaded = crate::config_file::load(&self.context.config_file);
        Ok(loaded.map_err(|e| e.message)?.config.mac_apps)
    }

    /// The apps that thread `id` has the user's yes for.
    async fn allowed(&self, id: &str) -> Result<Vec<MacApp>, String> {
        let kept = self.context.db.get_metadata(id, ALLOWED_KEY).await;
        let kept = kept.map_err(|e| format!("{e:#}"))?;
        // One that can't be read is no yes.
        Ok(kept
            .and_then(|kept| serde_json::from_str(&kept).ok())
            .unwrap_or_default())
    }

    /// `macApps/read`, and with `ask` `macApps/access/request`.
    pub(super) async fn mac_apps(
        &self,
        ask: Option<MacApp>,
    ) -> Result<MacAppsResponse, koda_protocol::rpc::ErrorObject> {
        let settings = self.mac_settings().map_err(super::internal)?;
        let calendar = match &self.mac_reader {
            Some(reader) => calendar(reader, &settings, ask == Some(MacApp::Calendar)).await,
            None => CalendarState {
                enabled: false,
                access: MacAppAccess::Refused,
                calendars: Vec::new(),
                error: None,
            },
        };
        Ok(MacAppsResponse {
            supported: self.mac_reader.is_some(),
            ask: settings.ask.unwrap_or(true),
            calendar,
        })
    }
}

/// Calendar as Settings shows it.
async fn calendar(reader: &Reader, settings: &MacAppsToml, ask: bool) -> CalendarState {
    let enabled = settings.calendar.enabled == Some(true);
    let (access, calendars, error) = match reader.calendars(ask).await {
        Ok((access, calendars)) => (access, calendars, None),
        Err(why) => (MacAppAccess::NotAsked, Vec::new(), Some(why)),
    };
    let picked = chosen(&settings.calendar.calendars, &calendars);
    let mut calendars: Vec<CalendarEntry> = calendars
        .into_iter()
        .map(|one| CalendarEntry {
            chosen: picked.contains(&one),
            id: one.id,
            name: one.name,
            account: one.account,
        })
        .collect();
    // In the order of the names, whatever the Mac's.
    calendars.sort_by_cached_key(|one| (one.name.to_lowercase(), one.account.clone()));
    CalendarState {
        enabled,
        access,
        calendars,
        error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calendar(id: &str, name: &str, account: &str) -> MacCalendar {
        MacCalendar {
            id: id.into(),
            name: name.into(),
            account: account.into(),
        }
    }

    /// Two calendars can have one name: a pick never opens the other one.
    #[test]
    fn a_pick_finds_its_calendar_and_no_other() {
        let mac = [
            calendar("1", "Family", "iCloud"),
            calendar("2", "Family", "Google"),
            calendar("3", "Home", "iCloud"),
        ];
        for (id, name, account, found) in [
            (Some("1"), "Family", "iCloud", Some("1")),
            // Renamed since.
            (Some("1"), "Us", "iCloud", Some("1")),
            // Its account was added again, which gave it a new id.
            (Some("9"), "Family", "Google", Some("2")),
            // Written by hand.
            (None, "Home", "", Some("3")),
            (None, "Family", "Google", Some("2")),
            // It could be either.
            (None, "Family", "", None),
            (Some("9"), "Work", "iCloud", None),
        ] {
            let pick = CalendarNameToml {
                id: id.map(Into::into),
                name: name.into(),
                account: account.into(),
            };
            let got = chosen(&[pick.clone(), pick], &mac);
            let ids: Vec<&str> = got.iter().map(|one| one.id.as_str()).collect();
            assert_eq!(
                ids,
                found.into_iter().collect::<Vec<_>>(),
                "{name} {account}"
            );
        }
    }
}
