//! What a thread may read of the Mac's own apps, as the host knows it: what the
//! user turned on in `config.toml` (`[mac_apps]`), the yes of each thread, and
//! the reader ([`crate::mac_apps`]). All of it is looked up anew for each call,
//! so a change in Settings holds from the next one on.
//!
//! The settings come from the host's own config, never from what a client sent
//! for one thread.

use std::collections::BTreeMap;
use std::sync::Weak;

use koda_config::{CalendarNameToml, MacAppsToml, MailAccountToml};
use koda_core::mac_apps::{
    CalendarRead, EmailText, MacAppScope, MacApps, MailRead, MessagesRead, Readable, Sought,
};
use koda_protocol::config::{ConfigBatchWriteParams, ConfigEdit, MergeStrategy};
use koda_protocol::mac_apps::{
    CalendarEntry, CalendarState, MacApp, MacAppAccess, MacAppsResponse, MailAccountEntry,
    MailState, MessagesState, ModelPlace,
};
use koda_state::thread_store::ThreadStore as _;

use super::Host;
use crate::mac_apps::{MacAccount, MacCalendar, Reader};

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

const MAIL_NOT_LET: &str = "macOS doesn't let Koda read the mail. The user can switch Koda on in \
     System Settings > Privacy & Security > Full Disk Access. If it isn't in that list, they have \
     to add it, and if it is on there already, to take it out and add it again: \
     https://lijunzh.github.io/koda/mac-apps.html#full-disk-access says how.";
const MESSAGES_NOT_LET: &str = "macOS doesn't let Koda read the messages. The user can switch Koda \
     on in System Settings > Privacy & Security > Full Disk Access. If it isn't in that list, they \
     have to add it, and if it is on there already, to take it out and add it again: \
     https://lijunzh.github.io/koda/mac-apps.html#full-disk-access says how.";
const MAIL_GONE: &str = "None of the accounts that the user picked is in this Mac's Mail now. They \
     can pick others in the desktop app under Settings > Mac apps.";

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
    let (calendar, mail) = (&settings.calendar, &settings.mail);
    let scope = |app, enabled: Option<bool>, names: Vec<String>| {
        (enabled == Some(true)).then(|| MacAppScope {
            app,
            names,
            ask: asks(settings, app),
        })
    };
    // Of these two there is nothing to read until something is picked.
    let picked = |scope: Option<MacAppScope>| scope.filter(|scope| !scope.names.is_empty());
    [
        picked(scope(
            MacApp::Calendar,
            calendar.enabled,
            names(&calendar.calendars),
        )),
        picked(scope(MacApp::Mail, mail.enabled, names(&mail.accounts))),
        scope(MacApp::Messages, settings.messages.enabled, Vec::new()),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Write settings of `app` in the user's config.
fn write<const N: usize>(
    host: &Host,
    app: MacApp,
    settings: [(&str, serde_json::Value); N],
) -> Result<(), String> {
    let edit = |(name, value): (&str, serde_json::Value)| ConfigEdit {
        key_path: format!("mac_apps.{}.{name}", key(app)),
        value,
        merge_strategy: MergeStrategy::Replace,
    };
    let change = ConfigBatchWriteParams {
        edits: settings.into_iter().map(edit).collect(),
        expected_version: None,
    };
    let file = koda_config::ConfigFile::new(host.context.config_file.path());
    crate::config_file::write(&file, change).map_err(|e| e.message)?;
    Ok(())
}

/// The settings that say what can be read, without those on asking: a yes for all
/// threads changes one of those, and what may be read stays as it was.
fn picks(mut settings: MacAppsToml) -> MacAppsToml {
    settings.ask = None;
    settings.calendar.ask = None;
    settings.mail.ask = None;
    settings.messages.ask = None;
    settings
}

/// Its table in `[mac_apps]`.
fn key(app: MacApp) -> &'static str {
    match app {
        MacApp::Calendar => "calendar",
        MacApp::Mail => "mail",
        MacApp::Messages => "messages",
    }
}

/// Whether a thread asks before it first reads `app`.
fn asks(settings: &MacAppsToml, app: MacApp) -> bool {
    let own = match app {
        MacApp::Calendar => settings.calendar.ask,
        MacApp::Mail => settings.mail.ask,
        MacApp::Messages => settings.messages.ask,
    };
    own.or(settings.ask).unwrap_or(true)
}

/// Something that the user picks to be read: its id, its name, and what tells two of
/// one name apart, the account of a calendar or the address of an account.
trait Part: Clone + PartialEq {
    fn parts(&self) -> (Option<&str>, &str, &str);
}

impl Part for CalendarNameToml {
    fn parts(&self) -> (Option<&str>, &str, &str) {
        (self.id.as_deref(), &self.name, &self.account)
    }
}

impl Part for MacCalendar {
    fn parts(&self) -> (Option<&str>, &str, &str) {
        (Some(&self.id), &self.name, &self.account)
    }
}

impl Part for MailAccountToml {
    fn parts(&self) -> (Option<&str>, &str, &str) {
        (self.id.as_deref(), &self.name, &self.address)
    }
}

impl Part for MacAccount {
    fn parts(&self) -> (Option<&str>, &str, &str) {
        (Some(&self.id), &self.name, &self.address)
    }
}

/// The one on the Mac that a `pick` stands for: by its id or, for one written down
/// without it, by its name if that is one's alone. One whose id is gone is nobody
/// else's: another calendar can have its name.
fn find<'a, T: Part>(pick: &impl Part, there: &'a [T]) -> Option<&'a T> {
    let (id, name, more) = pick.parts();
    if id.is_some() {
        return there.iter().find(|one| one.parts().0 == id);
    }
    let same = |one: &&T| one.parts().1 == name && (more.is_empty() || one.parts().2 == more);
    let mut same = there.iter().filter(same);
    same.next().filter(|_| same.next().is_none())
}

/// Those `there` on the Mac that the user `picked`, and the picks that are none of
/// them.
fn chosen<P: Part, T: Part>(picked: &[P], there: &[T]) -> (Vec<T>, Vec<P>) {
    let (mut found, mut missing) = (Vec::new(), Vec::new());
    for pick in picked {
        match find(pick, there) {
            Some(one) if found.contains(one) => {}
            Some(one) => found.push(one.clone()),
            None => missing.push(pick.clone()),
        }
    }
    (found, missing)
}

/// Their names, with what tells them apart where two have one name.
fn names<T: Part>(all: &[T]) -> Vec<String> {
    let twice = |name: &str| all.iter().filter(|other| other.parts().1 == name).count() > 1;
    let name = |one: &T| match one.parts() {
        (_, name, more) if twice(name) && !more.is_empty() => format!("{name} ({more})"),
        (_, name, _) => name.to_string(),
    };
    all.iter().map(name).collect()
}

#[async_trait::async_trait]
impl MacApps for HostMacApps {
    async fn readable(&self, place: ModelPlace) -> Result<Readable, String> {
        let host = self.host()?;
        if host.mac_reader.is_none() {
            return Ok(Readable::default());
        }
        let settings = host.mac_settings()?;
        let mut apps = on(&settings);
        if apps.iter().any(|scope| scope.ask) {
            let allowed = host.allowed(&self.thread_id).await?;
            for scope in &mut apps {
                scope.ask &= allowed.get(&scope.app).is_none_or(|to| *to < place);
            }
        }
        Ok(Readable {
            apps,
            settings: picks(settings),
        })
    }

    async fn allow(
        &self,
        app: MacApp,
        place: ModelPlace,
        every_thread: bool,
    ) -> Result<(), String> {
        let host = self.host()?;
        // In this thread too: asked again later, it keeps its yes.
        let mut allowed = host.allowed(&self.thread_id).await?;
        let to = allowed.entry(app).or_insert(place);
        *to = (*to).max(place);
        let kept = serde_json::to_string(&allowed).map_err(|e| e.to_string())?;
        let db = &host.context.db;
        let kept = db.set_metadata(&self.thread_id, ALLOWED_KEY, &kept).await;
        kept.map_err(|e| format!("{e:#}"))?;
        if every_thread {
            write(&host, app, [("ask", false.into())])?;
        }
        Ok(())
    }

    async fn turn_off(&self, app: MacApp) -> Result<(), String> {
        // Turned on again, it is asked about again, also where the others aren't.
        let edits = [("enabled", false.into()), ("ask", true.into())];
        write(&*self.host()?, app, edits)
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
        if picks(host.mac_settings()?).calendar != asked.settings.calendar {
            return Err(CHANGED.into());
        }
        let (calendars, missing) = chosen(&asked.settings.calendar.calendars, &calendars);
        if calendars.is_empty() {
            return Err(GONE.into());
        }
        let names_read = names(&calendars);
        let named = calendars.into_iter().zip(&names_read);
        let named = named.map(|(one, name)| MacCalendar {
            name: name.clone(),
            ..one
        });
        let calendars: Vec<MacCalendar> = named.collect();
        Ok(CalendarRead {
            events: reader.events(&calendars, from, to).await?,
            names: names_read,
            missing: names(&missing),
        })
    }

    async fn mail(&self, asked: &Readable, sought: &Sought) -> Result<MailRead, String> {
        let host = self.host()?;
        let reader = host.mac_reader.as_ref().ok_or(MAIL_NOT_LET)?;
        let (accounts, missing) = host.mail_accounts(reader, asked).await?;
        let (emails, total) = reader.mail(&accounts, sought).await?;
        Ok(MailRead {
            emails,
            total,
            names: names(&accounts),
            missing,
        })
    }

    async fn messages(
        &self,
        asked: &Readable,
        from: &str,
        to: &str,
    ) -> Result<MessagesRead, String> {
        let host = self.host()?;
        let reader = host.mac_reader.as_ref().ok_or(MESSAGES_NOT_LET)?;
        if reader.messages_access().await? != MacAppAccess::Granted {
            return Err(MESSAGES_NOT_LET.into());
        }
        if picks(host.mac_settings()?).messages != asked.settings.messages {
            return Err(CHANGED.into());
        }
        reader.messages(from, to).await
    }

    async fn mail_texts(
        &self,
        asked: &Readable,
        ids: &[i64],
    ) -> Result<(Vec<EmailText>, Vec<String>), String> {
        let host = self.host()?;
        let reader = host.mac_reader.as_ref().ok_or(MAIL_NOT_LET)?;
        let (accounts, _) = host.mail_accounts(reader, asked).await?;
        Ok((reader.mail_texts(&accounts, ids).await?, names(&accounts)))
    }
}

impl Host {
    /// The accounts that can be read of those in `asked`, and the names of those that
    /// aren't in Mail now.
    async fn mail_accounts(
        &self,
        reader: &Reader,
        asked: &Readable,
    ) -> Result<(Vec<MacAccount>, Vec<String>), String> {
        let (access, accounts) = reader.mail_accounts().await?;
        if access != MacAppAccess::Granted {
            return Err(MAIL_NOT_LET.into());
        }
        if picks(self.mac_settings()?).mail != asked.settings.mail {
            return Err(CHANGED.into());
        }
        let (accounts, missing) = chosen(&asked.settings.mail.accounts, &accounts);
        if accounts.is_empty() {
            return Err(MAIL_GONE.into());
        }
        Ok((accounts, names(&missing)))
    }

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
        let (calendar, mail, messages) = match &self.mac_reader {
            Some(reader) => tokio::join!(
                calendar(reader, &settings, ask == Some(MacApp::Calendar)),
                mail(reader, &settings, ask == Some(MacApp::Mail)),
                messages(reader, &settings, ask == Some(MacApp::Messages)),
            ),
            None => (
                CalendarState {
                    enabled: false,
                    ask: false,
                    access: MacAppAccess::Refused,
                    calendars: Vec::new(),
                    error: None,
                },
                MailState {
                    enabled: false,
                    ask: false,
                    access: MacAppAccess::Refused,
                    accounts: Vec::new(),
                    error: None,
                },
                MessagesState {
                    enabled: false,
                    ask: false,
                    access: MacAppAccess::Refused,
                    error: None,
                },
            ),
        };
        Ok(MacAppsResponse {
            supported: self.mac_reader.is_some(),
            reader: self.mac_reader.as_ref().and_then(Reader::app),
            ask: {
                let all = [
                    (calendar.enabled, calendar.ask),
                    (mail.enabled, mail.ask),
                    (messages.enabled, messages.ask),
                ];
                match all.iter().any(|(on, _)| *on) {
                    true => all.iter().any(|(on, ask)| *on && *ask),
                    false => settings.ask.unwrap_or(true),
                }
            },
            calendar,
            mail,
            messages,
        })
    }
}

/// Mail as Settings shows it. Looked at only while it is on, or to turn it on: on some
/// versions of macOS the first look puts Koda on a list in System Settings.
async fn mail(reader: &Reader, settings: &MacAppsToml, ask: bool) -> MailState {
    let enabled = settings.mail.enabled == Some(true);
    let (access, accounts, error) = match enabled || ask {
        false => (MacAppAccess::NotAsked, Vec::new(), None),
        true => match reader.mail_accounts().await {
            Ok((access, accounts)) => (access, accounts, None),
            Err(why) => (MacAppAccess::NotAsked, Vec::new(), Some(why)),
        },
    };
    let (picked, gone) = chosen(&settings.mail.accounts, &accounts);
    let gone = gone.into_iter().filter(|_| access == MacAppAccess::Granted);
    let gone = gone.map(|pick| MailAccountEntry {
        id: pick.id.clone().unwrap_or_default(),
        name: pick.name.clone(),
        address: pick.address.clone(),
        chosen: true,
        missing: true,
    });
    let gone: Vec<MailAccountEntry> = gone.collect();
    let there = accounts.into_iter().map(|one| MailAccountEntry {
        chosen: picked.contains(&one),
        id: one.id,
        name: one.name,
        address: one.address,
        missing: false,
    });
    let mut accounts: Vec<MailAccountEntry> = there.chain(gone).collect();
    accounts.sort_by_cached_key(|one| (one.name.to_lowercase(), one.address.clone()));
    MailState {
        enabled,
        ask: asks(settings, MacApp::Mail),
        access,
        accounts,
        error,
    }
}

/// Messages as Settings shows it, looked at as Mail is.
async fn messages(reader: &Reader, settings: &MacAppsToml, ask: bool) -> MessagesState {
    let enabled = settings.messages.enabled == Some(true);
    let (access, error) = match enabled || ask {
        false => (MacAppAccess::NotAsked, None),
        true => match reader.messages_access().await {
            Ok(access) => (access, None),
            Err(why) => (MacAppAccess::NotAsked, Some(why)),
        },
    };
    MessagesState {
        enabled,
        ask: asks(settings, MacApp::Messages),
        access,
        error,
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
        ask: asks(settings, MacApp::Calendar),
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
        assert_eq!(super::names(&picked), names);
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
        let calendar = MacApp::Calendar;
        let asks = async |place| {
            let readable = thread.readable(place).await.unwrap();
            readable.scope(calendar).unwrap().ask
        };
        assert!(asks(ThisComputer).await);
        thread.allow(calendar, ThisComputer, false).await.unwrap();
        assert!(!asks(ThisComputer).await);
        assert!(asks(Network).await && asks(Provider).await);
        thread.allow(calendar, Provider, false).await.unwrap();
        thread.allow(calendar, ThisComputer, false).await.unwrap();
        assert!(!asks(Provider).await && !asks(Network).await);
        thread.allow(calendar, ThisComputer, true).await.unwrap();
        let config = std::fs::read_to_string(bench.root.join("config.toml")).unwrap();
        assert!(config.contains("ask = false"), "{config}");
        // That app alone.
        let config = format!("{config}\n[mac_apps.messages]\nenabled = true\n");
        std::fs::write(bench.root.join("config.toml"), config).unwrap();
        let other = HostMacApps::new(bench.host.me.clone(), "another".into());
        let readable = other.readable(Provider).await.unwrap();
        assert!(!readable.scope(calendar).unwrap().ask);
        assert!(readable.scope(MacApp::Messages).unwrap().ask);
        other.turn_off(calendar).await.unwrap();
        let readable = other.readable(Provider).await.unwrap();
        assert!(readable.scope(calendar).is_none() && readable.scope(MacApp::Messages).is_some());
        let config = std::fs::read_to_string(bench.root.join("config.toml")).unwrap();
        assert!(
            config.contains("ask = true") && config.contains("Home"),
            "{config}"
        );
    }
}
