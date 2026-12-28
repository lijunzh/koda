//! What a thread may read of the Mac's own apps, as the host knows it: what the
//! user turned on in `config.toml` (`[mac_apps]`), the yes of each thread, and
//! the reader ([`crate::mac_apps`]). All of it is looked up anew for each call,
//! so a change in Settings holds from the next one on.
//!
//! The settings come from the host's own config, never from what a client sent
//! for one thread.

use std::collections::BTreeMap;
use std::sync::Weak;

use koda_config::{CalendarNameToml, MacAppsToml};
use koda_core::mac_apps::{CalendarRead, MacApps, Readable};
use koda_protocol::config::{ConfigBatchWriteParams, ConfigEdit, MergeStrategy};
use koda_protocol::mac_apps::{
    CalendarEntry, CalendarState, MacApp, MacAppAccess, MacAppScope, MacAppsResponse, ModelPlace,
};
use koda_state::thread_store::ThreadStore as _;

use super::Host;
use crate::mac_apps::{MacCalendar, Reader};

/// Where a thread's yes is kept ([`Allowed`]).
const ALLOWED_KEY: &str = "mac_apps";

/// A thread's yes: the apps it holds for, each with the farthest place of a model
/// that the user said yes to.
type Allowed = BTreeMap<MacApp, ModelPlace>;

/// What the model is told where macOS doesn't let Koda read.
const NOT_LET: &str = "macOS doesn't let Koda read the calendar. The user can change that in \
     System Settings > Privacy & Security > Calendars, or from Koda's Settings > Mac apps.";
const CHANGED: &str = "The user changed what Koda may read while this waited, so nothing was read. Call \
     again.";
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

/// The names of the calendars picked, with the account where two have one name.
fn told_apart(picked: &[CalendarNameToml]) -> Vec<String> {
    let twice = |name: &str| picked.iter().filter(|other| other.name == name).count() > 1;
    let name = |pick: &CalendarNameToml| match twice(&pick.name) && !pick.account.is_empty() {
        true => format!("{} ({})", pick.name, pick.account),
        false => pick.name.clone(),
    };
    picked.iter().map(name).collect()
}

/// The apps that are on, each with what of it.
fn on(settings: &MacAppsToml) -> Vec<MacAppScope> {
    let calendar = &settings.calendar;
    let picked = calendar.enabled == Some(true) && !calendar.calendars.is_empty();
    let scope = || MacAppScope {
        app: MacApp::Calendar,
        names: told_apart(&calendar.calendars),
    };
    picked.then(scope).into_iter().collect()
}

/// The calendar of the Mac's that a `pick` stands for: by its id or, for one
/// written down without it, by the name and account if they are one calendar's
/// alone. One whose id is gone is nobody else's: another calendar can have its name.
fn find<'a>(pick: &CalendarNameToml, calendars: &'a [MacCalendar]) -> Option<&'a MacCalendar> {
    if let Some(id) = &pick.id {
        return calendars.iter().find(|one| one.id == *id);
    }
    let same = |one: &&MacCalendar| {
        one.name == pick.name && (pick.account.is_empty() || one.account == pick.account)
    };
    let mut same = calendars.iter().filter(same);
    same.next().filter(|_| same.next().is_none())
}

/// Those of the Mac's `calendars` that the user `picked`, and the picks that are
/// none of them.
fn chosen<'a>(
    picked: &'a [CalendarNameToml],
    calendars: &[MacCalendar],
) -> (Vec<MacCalendar>, Vec<&'a CalendarNameToml>) {
    let (mut found, mut missing) = (Vec::new(), Vec::new());
    for pick in picked {
        match find(pick, calendars) {
            Some(one) if found.contains(one) => {}
            Some(one) => found.push(one.clone()),
            None => missing.push(pick),
        }
    }
    (found, missing)
}

#[async_trait::async_trait]
impl MacApps for HostMacApps {
    async fn readable(&self, place: ModelPlace) -> Result<Readable, String> {
        let host = self.host()?;
        if host.mac_reader.is_none() {
            return Ok(Readable::default());
        }
        let settings = host.mac_settings()?;
        let apps = on(&settings);
        let ask = !apps.is_empty() && settings.ask != Some(false) && {
            let allowed = host.allowed(&self.thread_id).await?;
            let has = |app: &MacApp| allowed.get(app).is_some_and(|to| *to >= place);
            !apps.iter().all(|scope| has(&scope.app))
        };
        Ok(Readable {
            apps,
            ask,
            settings,
        })
    }

    async fn allow(
        &self,
        asked: &Readable,
        place: ModelPlace,
        every_thread: bool,
    ) -> Result<(), String> {
        let host = self.host()?;
        // In this thread too: asked again later, it keeps its yes.
        let mut allowed = host.allowed(&self.thread_id).await?;
        for scope in &asked.apps {
            let to = allowed.entry(scope.app).or_insert(place);
            *to = (*to).max(place);
        }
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
        asked: &Readable,
        from: &str,
        to: &str,
        attended: bool,
    ) -> Result<CalendarRead, String> {
        let host = self.host()?;
        let reader = host.mac_reader.as_ref().ok_or(NOT_LET)?;
        let (mut access, mut calendars) = reader.calendars(false).await?;
        if access == MacAppAccess::NotAsked && attended {
            (access, calendars) = reader.calendars(true).await?;
        }
        if access != MacAppAccess::Granted {
            return Err(NOT_LET.into());
        }
        // Koda's question can wait for hours, and macOS's for minutes.
        if host.mac_settings()?.calendar != asked.settings.calendar {
            return Err(CHANGED.into());
        }
        let (calendars, missing) = chosen(&asked.settings.calendar.calendars, &calendars);
        if calendars.is_empty() {
            return Err(GONE.into());
        }
        Ok(CalendarRead {
            events: reader.events(&calendars, from, to).await?,
            names: calendars.into_iter().map(|one| one.name).collect(),
            missing: missing.into_iter().map(|pick| pick.name.clone()).collect(),
        })
    }
}

impl Host {
    fn mac_settings(&self) -> Result<MacAppsToml, String> {
        let loaded = crate::config_file::load(&self.context.config_file);
        Ok(loaded.map_err(|e| e.message)?.config.mac_apps)
    }

    /// What thread `id` has the user's yes for.
    async fn allowed(&self, id: &str) -> Result<Allowed, String> {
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
    let (picked, gone) = chosen(&settings.calendar.calendars, &calendars);
    // Nothing is known of them until macOS lets Koda look.
    let gone = gone.into_iter().filter(|_| access == MacAppAccess::Granted);
    let gone = gone.map(|pick| CalendarEntry {
        id: pick.id.clone().unwrap_or_default(),
        name: pick.name.clone(),
        account: pick.account.clone(),
        chosen: true,
        missing: true,
    });
    let gone: Vec<CalendarEntry> = gone.collect();
    let there = calendars.into_iter().map(|one| CalendarEntry {
        chosen: picked.contains(&one),
        id: one.id,
        name: one.name,
        account: one.account,
        missing: false,
    });
    let mut calendars: Vec<CalendarEntry> = there.chain(gone).collect();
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
            // Gone, while another one has its name.
            (Some("9"), "Family", "Google", None),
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
            let picks = [pick.clone(), pick];
            let (got, missing) = chosen(&picks, &mac);
            assert_eq!(missing.is_empty(), found.is_some(), "{name} {account}");
            let ids: Vec<&str> = got.iter().map(|one| one.id.as_str()).collect();
            assert_eq!(
                ids,
                found.into_iter().collect::<Vec<_>>(),
                "{name} {account}"
            );
        }
    }

    #[test]
    fn two_of_one_name_are_told_apart() {
        let pick = |name: &str, account: &str| CalendarNameToml {
            name: name.into(),
            account: account.into(),
            ..Default::default()
        };
        let picked = [
            pick("Family", "iCloud"),
            pick("Family", "Google"),
            pick("Home", "iCloud"),
        ];
        let names = ["Family (iCloud)", "Family (Google)", "Home"];
        assert_eq!(told_apart(&picked), names);
    }

    /// A yes for a model on this computer is none for one with a provider, where
    /// the text would leave it; a yes for that one covers both.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_yes_holds_as_far_as_the_model_was() {
        use super::super::thread_archive::tests::Bench;
        use ModelPlace::{Network, Provider, ThisComputer};
        let reader = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-mac-reader.sh");
        koda_config::runtime_env::set("KODA_MAC_READER", reader);
        let bench = Bench::new().await;
        let on = "[mac_apps.calendar]\nenabled = true\ncalendars = [{ name = \"Home\" }]\n";
        std::fs::write(bench.root.join("config.toml"), on).unwrap();
        let thread = HostMacApps::new(bench.host.me.clone(), bench.caller.clone());
        let asks = async |place| thread.readable(place).await.unwrap().ask;
        assert!(asks(ThisComputer).await);
        let asked = thread.readable(ThisComputer).await.unwrap();
        thread.allow(&asked, ThisComputer, false).await.unwrap();
        assert!(!asks(ThisComputer).await);
        assert!(asks(Network).await && asks(Provider).await);
        thread.allow(&asked, Provider, false).await.unwrap();
        thread.allow(&asked, ThisComputer, false).await.unwrap();
        assert!(!asks(Provider).await && !asks(Network).await);
        thread.allow(&asked, ThisComputer, true).await.unwrap();
        let config = std::fs::read_to_string(bench.root.join("config.toml")).unwrap();
        assert!(config.contains("ask = false"), "{config}");
    }
}
