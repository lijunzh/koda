//! The program that reads what the Mac's own apps keep (`mac/main.swift`):
//! where it is, and asking it something. macOS gives its permission to that
//! program, by its signature, so neither this server has it nor a command that
//! a thread runs.
//!
//! `koda` carries it, as a small app, and writes it to its own folder when it
//! is first needed. It is started for each question, answers and ends.
//!
//! What it answers is the user's own: none of it goes to a log.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use koda_core::mac_apps::{
    CalendarEvent, Conversation, Email, EmailText, Message, MessagesRead, Reaction, Sought,
};
use koda_protocol::mac_apps::MacAppAccess;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// The reader's files, by their place in it; none where it wasn't built.
const FILES: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/reader.rs"));

/// The folder it goes to, in Koda's.
const FOLDER: &str = "reader";
/// Its program, in it.
const PROGRAM: &str = "Contents/MacOS/Koda";

/// How long it has to read.
const TO_READ: Duration = Duration::from_secs(30);
/// How long the user has to answer macOS.
const TO_ANSWER: Duration = Duration::from_secs(5 * 60);
/// The most it may answer: a year of events is far less.
const MOST: u64 = 32 * 1024 * 1024;

/// A calendar on the Mac.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct MacCalendar {
    pub id: String,
    pub name: String,
    pub account: String,
}

/// An event as the reader tells it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MacEvent {
    title: String,
    calendar: String,
    start: String,
    end: String,
    all_day: bool,
    link: String,
    location: Option<String>,
    notes: Option<String>,
    organizer: Option<String>,
    #[serde(default)]
    attendees: Vec<String>,
    answer: Option<String>,
    #[serde(default)]
    canceled: bool,
}

/// An account in Mail.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct MacAccount {
    pub id: String,
    pub name: String,
    pub address: String,
}

/// An email as the reader finds it.
#[derive(Debug, Deserialize)]
struct MacEmail {
    id: i64,
    account: String,
    from: String,
    address: String,
    subject: String,
    date: String,
    read: bool,
    answered: bool,
    inbox: bool,
    summary: String,
    link: String,
}

/// An email as it came, in base64.
#[derive(Debug, Deserialize)]
struct MacEmailText {
    id: i64,
    account: String,
    source: String,
    cut: bool,
}

/// A conversation as the reader tells it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MacConversation {
    with: String,
    people: Vec<String>,
    addresses: Vec<String>,
    group: bool,
    answered: bool,
    reaction: Option<String>,
    unknown_sender: bool,
    link: String,
    messages: Vec<MacMessage>,
}

#[derive(Debug, Deserialize)]
struct MacMessage {
    from: Option<String>,
    date: String,
    text: String,
    attached: usize,
    unread: bool,
    reactions: Vec<MacReaction>,
}

#[derive(Debug, Deserialize)]
struct MacReaction {
    from: Option<String>,
    with: String,
}

#[derive(Debug, Deserialize)]
struct Answer {
    access: Option<MacAppAccess>,
    calendars: Option<Vec<MacCalendar>>,
    events: Option<Vec<MacEvent>>,
    accounts: Option<Vec<MacAccount>>,
    mail: Option<Vec<MacEmail>>,
    total: Option<usize>,
    texts: Option<Vec<MacEmailText>>,
    conversations: Option<Vec<MacConversation>>,
    nameless: Option<bool>,
    error: Option<String>,
}

/// The reader.
#[derive(Debug)]
pub(crate) struct Reader {
    /// Another program in its place, for tests (`KODA_MAC_READER`).
    instead: Option<PathBuf>,
    /// The folder the carried one goes to.
    folder: PathBuf,
    /// Held while it is written there.
    writing: tokio::sync::Mutex<()>,
}

impl Reader {
    /// The reader, for a Koda whose folder is `koda_home`; `None` where there is
    /// none, as on Linux.
    pub(crate) fn find(koda_home: &Path) -> Option<Self> {
        let instead = koda_config::runtime_env::get("KODA_MAC_READER").map(PathBuf::from);
        (instead.is_some() || !FILES.is_empty()).then(|| Self {
            instead,
            folder: koda_home.join(FOLDER),
            writing: tokio::sync::Mutex::default(),
        })
    }

    /// Whether macOS lets it read the calendars, and those, if so. With `ask`,
    /// macOS asks the user first, unless it has.
    pub(crate) async fn calendars(
        &self,
        ask: bool,
    ) -> Result<(MacAppAccess, Vec<MacCalendar>), String> {
        let (question, within) = match ask {
            true => ("askForCalendars", TO_ANSWER),
            false => ("calendars", TO_READ),
        };
        let answer = self.ask(json!({"do": question}), within).await?;
        let access = answer.access.ok_or("the reader gave no answer")?;
        Ok((access, answer.calendars.unwrap_or_default()))
    }

    /// The events of `calendars` from one day to another, that one included.
    pub(crate) async fn events(
        &self,
        calendars: &[MacCalendar],
        from: &str,
        to: &str,
    ) -> Result<Vec<CalendarEvent>, String> {
        let ids: Vec<&str> = calendars.iter().map(|one| one.id.as_str()).collect();
        let question = json!({"do": "events", "calendars": ids, "from": from, "to": to});
        let answer = self.ask(question, TO_READ).await?;
        let events = answer.events.ok_or("the reader gave no events")?;
        let told = events.into_iter().filter_map(|event| {
            // Only from the calendars that were asked for, whatever it says.
            let calendar = calendars.iter().find(|one| one.id == event.calendar)?;
            Some(CalendarEvent {
                title: event.title,
                calendar: calendar.name.clone(),
                start: event.start,
                end: event.end,
                all_day: event.all_day,
                link: event.link,
                location: event.location,
                notes: event.notes,
                organizer: event.organizer,
                attendees: event.attendees,
                answer: event.answer,
                canceled: event.canceled,
            })
        });
        Ok(told.collect())
    }

    /// Where it is, as the app that the user finds, once it was needed.
    pub(crate) fn app(&self) -> Option<String> {
        let app = self.folder.join("Koda.app");
        (self.instead.is_none() && app.exists()).then(|| app.display().to_string())
    }

    /// Whether macOS lets it read what Mail keeps, and the accounts, if so. Some versions
    /// of macOS put it on the list in System Settings, where the user can, at the first try.
    pub(crate) async fn mail_accounts(&self) -> Result<(MacAppAccess, Vec<MacAccount>), String> {
        let answer = self.ask(json!({"do": "mailAccounts"}), TO_READ).await?;
        let access = answer.access.ok_or("the reader gave no answer")?;
        Ok((access, answer.accounts.unwrap_or_default()))
    }

    /// The emails that came to `accounts` and that `sought` is about, newest first,
    /// and how many there are: of very many, only the newest are given.
    pub(crate) async fn mail(
        &self,
        accounts: &[MacAccount],
        sought: &Sought,
    ) -> Result<(Vec<Email>, usize), String> {
        let ids: Vec<&str> = accounts.iter().map(|one| one.id.as_str()).collect();
        let question = json!({
            "do": "mail", "accounts": ids, "from": sought.from, "to": sought.to,
            "search": sought.search, "unanswered": sought.unanswered,
            "inbox": sought.inbox, "unread": sought.unread,
        });
        let answer = self.ask(question, TO_READ).await?;
        let mail = answer.mail.ok_or("the reader gave no mail")?;
        let total = answer.total.unwrap_or(mail.len());
        // Only from the accounts that were asked for, whatever it says.
        let mail = mail.into_iter().filter(|one| ids.contains(&&*one.account));
        let told = mail.map(|one| Email {
            id: one.id,
            from: one.from,
            address: one.address,
            subject: one.subject,
            date: one.date,
            read: one.read,
            answered: one.answered,
            inbox: one.inbox,
            beginning: one.summary,
            link: one.link,
        });
        Ok((told.collect(), total))
    }

    /// Those of the emails `ids` that came to `accounts`, whole, in that order.
    pub(crate) async fn mail_texts(
        &self,
        accounts: &[MacAccount],
        ids: &[i64],
    ) -> Result<Vec<EmailText>, String> {
        let own: Vec<&str> = accounts.iter().map(|one| one.id.as_str()).collect();
        let question = json!({"do": "mailTexts", "accounts": own, "ids": ids});
        let answer = self.ask(question, TO_READ).await?;
        let texts = answer.texts.ok_or("the reader gave no emails")?;
        let find = |id: &i64| {
            let one = texts.iter().find(|one| one.id == *id)?;
            let source = own.contains(&&*one.account).then_some(&one.source)?;
            let source = base64::Engine::decode(&base64::prelude::BASE64_STANDARD, source).ok()?;
            Some(email_text(one.id, &source, one.cut))
        };
        Ok(ids.iter().filter_map(find).collect())
    }

    /// Whether macOS lets it read what Messages keeps.
    pub(crate) async fn messages_access(&self) -> Result<MacAppAccess, String> {
        let answer = self.ask(json!({"do": "messagesAccess"}), TO_READ).await?;
        Ok(answer.access.ok_or("the reader gave no answer")?)
    }

    /// The conversations with a message from one day to another, that one included.
    pub(crate) async fn messages(&self, from: &str, to: &str) -> Result<MessagesRead, String> {
        let question = json!({"do": "messages", "from": from, "to": to});
        let answer = self.ask(question, TO_READ).await?;
        let all = answer.conversations.ok_or("the reader gave no messages")?;
        let reaction = |one: MacReaction| Reaction {
            from: one.from,
            with: one.with,
        };
        let message = |one: MacMessage| Message {
            from: one.from,
            date: one.date,
            text: one.text,
            attached: one.attached,
            unread: one.unread,
            reactions: one.reactions.into_iter().map(reaction).collect(),
        };
        let told = all.into_iter().map(|one| Conversation {
            with: one.with,
            people: one.people,
            addresses: one.addresses,
            group: one.group,
            answered: one.answered,
            reaction: one.reaction,
            unknown_sender: one.unknown_sender,
            link: one.link,
            messages: one.messages.into_iter().map(message).collect(),
        });
        Ok(MessagesRead {
            conversations: told.collect(),
            nameless: answer.nameless == Some(true),
        })
    }

    async fn ask(&self, question: Value, within: Duration) -> Result<Answer, String> {
        let program = self.program().await?;
        let answered = tokio::time::timeout(within, run(&program, question.to_string()));
        let answer = match answered.await {
            Ok(answer) => answer.map_err(|e| format!("the reader didn't run: {e}"))?,
            Err(_) => return Err("the reader took too long".into()),
        };
        if answer.len() as u64 >= MOST {
            return Err("that is too much to read at once: ask for fewer days".into());
        }
        // Without what it holds, which is the user's.
        let answer: Answer =
            serde_json::from_slice(&answer).map_err(|_| "the reader's answer can't be read")?;
        match answer.error {
            Some(why) => Err(why),
            None => Ok(answer),
        }
    }

    /// The program to start, written out first if it isn't there as this Koda
    /// has it.
    async fn program(&self) -> Result<PathBuf, String> {
        if let Some(instead) = &self.instead {
            return Ok(instead.clone());
        }
        let _writing = self.writing.lock().await;
        let folder = self.folder.clone();
        let written = tokio::task::spawn_blocking(move || write_out(&folder, FILES));
        let written = written.await.map_err(|e| e.to_string())?;
        written.map_err(|e| format!("the reader couldn't be written: {e}"))
    }
}

/// An email as it came, in words: its text, or its page as text where it has none.
fn email_text(id: i64, source: &[u8], cut: bool) -> EmailText {
    let Some(email) = mail_parser::MessageParser::default().parse(source) else {
        return EmailText {
            id,
            text: String::from_utf8_lossy(source).into_owned(),
            cut,
            ..Default::default()
        };
    };
    let people = |list: Option<mail_parser::AddressList>| {
        let one = |addr: mail_parser::Mailbox| match (addr.name(), addr.address()) {
            (Some(name), Some(address)) => format!("{name} <{address}>"),
            (name, address) => name.or(address).unwrap_or_default().to_string(),
        };
        let all = list.map(|list| list.mailboxes().map(one).collect::<Vec<_>>());
        all.unwrap_or_default().join(", ")
    };
    let part = |count: usize, text: &dyn Fn(usize) -> Option<String>| {
        let parts: Vec<String> = (0..count).filter_map(text).collect();
        parts.join("\n")
    };
    let plain = part(email.text_body().len(), &|at| {
        Some(email.body_text(at)?.into_owned())
    });
    let page = part(email.html_body().len(), &|at| {
        Some(mail_parser::html_to_text(&email.body_html(at)?))
    });
    // Some senders leave the text empty, or have it say only that there is a page.
    let (long, short) = (page.trim().chars().count(), plain.trim().chars().count());
    let text = if long > 4 * short + 50 || short == 0 {
        page
    } else {
        plain
    };
    // Also a picture shown in the text, which isn't an attachment to the parser.
    let is_file = |part: &mail_parser::MessagePart| {
        let text = part.in_text_body() || part.in_html_body();
        !part.is_multipart() && !(text && part.is_text())
    };
    let files = email.parts().filter(is_file);
    let files = files.map(|part| match part.attachment_name() {
        Some(name) => name.to_string(),
        None if part.is_message() => "a forwarded email".to_string(),
        None => "a file without a name".to_string(),
    });
    let attached: Vec<String> = files.collect();
    EmailText {
        id,
        from: people(email.from()),
        to: people(email.to()),
        date: email
            .date()
            .map(|date| date.to_rfc3339())
            .unwrap_or_default(),
        subject: email.subject().unwrap_or_default().to_string(),
        text,
        attached,
        cut,
    }
}

/// Start it, ask, and take what it answers.
async fn run(program: &Path, question: String) -> std::io::Result<Vec<u8>> {
    let mut command = tokio::process::Command::new(program);
    // Koda's own environment can hold keys, which it has no use for.
    command.env_clear();
    // The last is for tests: another home folder, with made-up data in it.
    for name in [
        "HOME",
        "USER",
        "LOGNAME",
        "TMPDIR",
        "PATH",
        "LANG",
        "TZ",
        "KODA_READER_HOME",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // It waits as long as the user takes to answer macOS.
    koda_sandbox::descriptors::stdio_only(&mut command);
    let mut child = command.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(question.as_bytes()).await?;
    }
    let mut answer = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        stdout.take(MOST).read_to_end(&mut answer).await?;
    }
    child.wait().await?;
    Ok(answer)
}

/// Make sure that the app in `folder` is made of `files`, and give its program.
/// One that is as it should be stays: macOS remembers it.
fn write_out(folder: &Path, files: &[(&str, &[u8])]) -> std::io::Result<PathBuf> {
    let app = folder.join("Koda.app");
    let program = app.join(PROGRAM);
    let is_there = |app: &Path| {
        let same = |(file, bytes): &(&str, &[u8])| {
            std::fs::read(app.join(file)).is_ok_and(|found| found == *bytes)
        };
        files.iter().all(same)
    };
    if is_there(&app) {
        return Ok(program);
    }
    std::fs::create_dir_all(folder)?;
    // Beside it, and then put in its place whole.
    let new = tempfile::Builder::new().prefix("new-").tempdir_in(folder)?;
    let made = new.path().join("Koda.app");
    for (file, bytes) in files {
        let at = made.join(file);
        if let Some(parent) = at.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&at, bytes)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(made.join(PROGRAM), std::fs::Permissions::from_mode(0o755))?;
    }
    if app.exists() {
        std::fs::rename(&app, new.path().join("old"))?;
    }
    match std::fs::rename(&made, &app) {
        // Another Koda was faster.
        Err(_) if is_there(&app) => {}
        moved => moved?,
    }
    Ok(program)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A release without it would lose the feature without a word.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_koda_for_the_mac_carries_the_reader() {
        assert_eq!(FILES.len(), 5, "see the build's warning");
    }

    /// It starts from where Koda writes it, as itself, and says how things stand
    /// without macOS asking anyone. It isn't asked for a calendar here: on a Mac
    /// whose user said yes to it, it would answer.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn the_carried_reader_runs() {
        let dir = tempfile::tempdir().unwrap();
        let reader = Reader {
            instead: None,
            folder: dir.path().join("reader"),
            writing: Default::default(),
        };
        assert_eq!(reader.app(), None, "not needed yet");
        let wrong = reader.ask(json!({"do": "sing"}), TO_READ).await;
        let app = dir.path().join("reader/Koda.app").display().to_string();
        assert_eq!(reader.app(), Some(app));
        assert_eq!(wrong.unwrap_err(), "the reader can't do sing");
        let signed = std::process::Command::new("codesign")
            .args(["--verify", "--strict"])
            .arg(dir.path().join("reader/Koda.app"))
            .output()
            .unwrap();
        assert!(signed.status.success(), "{signed:?}");
        let shown = std::process::Command::new("codesign")
            .args(["--display", "--verbose", "--entitlements", "-"])
            .arg(dir.path().join("reader/Koda.app"))
            .output()
            .unwrap();
        let hardened = String::from_utf8_lossy(&shown.stderr);
        assert!(hardened.contains("(adhoc,runtime)"), "{hardened}");
        let may = String::from_utf8_lossy(&shown.stdout);
        assert!(may.contains("personal-information.calendars"), "{may}");
        // A command of a thread's gets nothing from it.
        let sandboxed = std::process::Command::new("sandbox-exec")
            .args(["-p", "(version 1)(allow default)"])
            .arg(dir.path().join("reader/Koda.app").join(PROGRAM))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&sandboxed.stdout);
        assert_eq!(said, "{\"error\":\"the reader doesn't run in a sandbox\"}");
    }

    /// Nor may a command load code of its own into the reader, to run with the
    /// reader's permissions.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_carried_reader_loads_no_code_of_others() {
        let dir = tempfile::tempdir().unwrap();
        let program = write_out(&dir.path().join("reader"), FILES).unwrap();
        let source = dir.path().join("other.c");
        let code = "#include <unistd.h>\n__attribute__((constructor)) \
                    static void in(void) { write(1, \"loaded\", 6); _exit(0); }\n";
        std::fs::write(&source, code).unwrap();
        let library = dir.path().join("other.dylib");
        let run = |command: &mut std::process::Command| {
            let output = command.stdin(Stdio::null()).output().unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        run(std::process::Command::new("xcrun")
            .args(["clang", "-dynamiclib", "-o"])
            .args([&library, &source]));
        let started =
            || run(std::process::Command::new(&program).env("DYLD_INSERT_LIBRARIES", &library));
        // macOS holds it so, but where its own protection is switched off, as on
        // GitHub's machines.
        let protection = run(std::process::Command::new("csrutil").arg("status"));
        if protection.contains("enabled") {
            let said = started();
            assert!(said.starts_with("{\"error\":"), "{said}");
        }
        // The same program signed the plain way would load it.
        let app = dir.path().join("reader/Koda.app");
        run(std::process::Command::new("codesign")
            .args(["--force", "--sign", "-"])
            .arg(app));
        assert_eq!(started(), "loaded");
    }

    /// What the carried reader answers with `home` for the user's home folder.
    #[cfg(target_os = "macos")]
    fn run_reader(program: &Path, home: &Path, question: Value) -> Value {
        run_reader_in("UTC", program, home, question)
    }

    #[cfg(target_os = "macos")]
    fn run_reader_in(zone: &str, program: &Path, home: &Path, question: Value) -> Value {
        use std::io::Write as _;
        let mut reader = std::process::Command::new(program)
            .env("KODA_READER_HOME", home)
            .env("TZ", zone)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = reader.stdin.take().unwrap();
        stdin.write_all(question.to_string().as_bytes()).unwrap();
        drop(stdin);
        serde_json::from_slice(&reader.wait_with_output().unwrap().stdout).unwrap()
    }

    /// Make the database `file` from `text`.
    #[cfg(target_os = "macos")]
    fn sql(file: &Path, text: &str) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let mut sqlite = std::process::Command::new("sqlite3");
        let made = sqlite.arg(file).arg(format!("\n{text}")).output().unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    /// Mail's own files, made up: only what came to the accounts named and isn't
    /// junk, once each, with whether it was answered, and its text from the file.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_carried_reader_finds_mail() {
        let dir = tempfile::tempdir().unwrap();
        let program = write_out(&dir.path().join("reader"), FILES).unwrap();
        let home = dir.path().join("home");
        let mail = home.join("Library/Mail/V10");
        let index = include_str!("../tests/mac/mail.sql");
        sql(&mail.join("MailData/Envelope Index"), index);
        let accounts = include_str!("../tests/mac/accounts.sql");
        sql(&home.join("Library/Accounts/Accounts4.sqlite"), accounts);
        let message = "Subject: Trip form\r\n\r\nPlease send the form.\r\n";
        for file in [
            "MINE/INBOX.mbox/S/Data/3/2/1/Messages/123456.partial.emlx",
            "MINE/Junk.mbox/S/Data/Messages/10.emlx",
            "MINE/INBOX.mbox/S/Data/Messages/17.emlx",
            "OTHERS/INBOX.mbox/S/Data/Messages/11.emlx",
            "OTHERS/INBOX.mbox/S/Data/Messages/19.emlx",
        ] {
            let file = mail.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let text = format!("{:<10}\n{message}<?xml notes?>", message.len());
            std::fs::write(file, text).unwrap();
        }
        let ask = |question: Value| run_reader(&program, &home, question);
        let accounts = ask(json!({"do": "mailAccounts"}));
        let none = tempfile::tempdir().unwrap();
        let nothing = run_reader(&program, none.path(), json!({"do": "mailAccounts"}));
        assert_eq!(nothing["error"], "Mail keeps nothing on this Mac");
        let mine = json!({"id": "MINE", "name": "iCloud", "address": "me@example.com"});
        let theirs = json!({"id": "OTHERS", "name": "Others", "address": "other@example.com"});
        let mut listed = accounts["accounts"].as_array().unwrap().clone();
        listed.sort_by_key(|one| one["id"].to_string());
        listed.retain(|one| one["id"] != "GMAIL");
        assert_eq!(listed, [mine, theirs]);

        let week = |zone, more: Value| {
            let mut week = json!({"do": "mail", "from": "2027-01-04", "to": "2027-01-10"});
            let more = more.as_object().unwrap().clone();
            week.as_object_mut().unwrap().extend(more);
            let answer = run_reader_in(zone, &program, &home, week);
            let found = answer["mail"].as_array().unwrap().clone();
            assert_eq!(answer["total"], found.len());
            let told = |one: &Value| {
                let mark = if one["answered"] == true { "+" } else { "" };
                format!("{mark}{}", one["subject"].as_str().unwrap())
            };
            found.iter().map(told).collect::<Vec<_>>()
        };
        let mine = week("UTC", json!({"accounts": ["MINE"]}));
        let all = ["+Shared", "No id B", "No id A", "+Re: Lesson", "Trip form"];
        assert_eq!(
            mine, all,
            "newest first, once each, and what is answered marked"
        );
        let waiting = week("UTC", json!({"accounts": ["MINE"], "unanswered": true}));
        assert_eq!(waiting, ["No id B", "No id A", "Trip form"]);
        // Opened in one mailbox, it isn't unread for being unopened in another.
        let unread = json!({"accounts": ["MINE"], "unread": true});
        let unopened = ["+Shared", "No id B", "No id A", "Trip form"];
        assert_eq!(week("UTC", unread.clone()), unopened);
        let opened = |read: u8| {
            let sql_text = format!("UPDATE messages SET read = {read} WHERE ROWID = 7;");
            sql(&mail.join("MailData/Envelope Index"), &sql_text);
        };
        opened(1);
        assert_eq!(week("UTC", unread), unopened[..3]);
        opened(0);
        // A reply that was begun, or thrown away, answers no one.
        for (mailbox, deleted) in [(60, 0), (6, 0), (2, 1)] {
            let reply = format!(
                "INSERT OR IGNORE INTO mailboxes VALUES (60, 'imap://MINE/Drafts', NULL); \
                 INSERT OR REPLACE INTO messages (ROWID, message_id, global_message_id, sender, \
                 subject, date_received, mailbox, deleted, conversation_id) \
                 VALUES (60, 60, 3, 2, 1, 1799157600, {mailbox}, {deleted}, 7);"
            );
            sql(&mail.join("MailData/Envelope Index"), &reply);
            let still = week("UTC", json!({"accounts": ["MINE"], "unanswered": true}));
            assert_eq!(still, waiting, "{mailbox}");
        }
        let search = json!({"accounts": ["MINE"], "search": "wednesday SCHOOL"});
        assert_eq!(week("UTC", search), ["Trip form"]);
        // Its own answer is a label's there.
        assert_eq!(week("UTC", json!({"accounts": ["GMAIL"]})), ["+Question"]);
        // The newer one of these two was put away, or never came there.
        let away = "INSERT INTO messages (ROWID, message_id, global_message_id, sender, \
             subject, date_received, mailbox) VALUES (40, 40, 3, 1, 5, 1799163600, 7);";
        sql(&mail.join("MailData/Envelope Index"), away);
        let gmail = |inbox: bool| week("UTC", json!({"accounts": ["GMAIL"], "inbox": inbox}));
        assert_eq!(gmail(false), ["No id A", "+Question"]);
        assert_eq!(gmail(true), ["+Question"]);
        // In the inbox by its label, whatever the spam still has of it.
        let spam = "INSERT INTO mailboxes VALUES (80, 'imap://GMAIL/%5BGmail%5D/Spam', 7); \
             INSERT INTO messages (ROWID, message_id, global_message_id, sender, subject, \
             date_received, mailbox) VALUES (80, 80, 80, 1, 6, 1799163601, 7), \
             (81, 80, 80, 1, 6, 1799163601, 80); INSERT INTO labels VALUES (80, 8);";
        sql(&mail.join("MailData/Envelope Index"), spam);
        assert_eq!(gmail(true), ["No id B", "+Question"]);
        assert_eq!(week("UTC", json!({"accounts": ["OTHERS"]})).len(), 2);
        // Another server's "All Mail" really has all of it, also what is a draft or junk.
        let all_mail = "INSERT INTO mailboxes VALUES (70, 'imap://ALL/INBOX', NULL), \
             (71, 'imap://ALL/All%20Mail', NULL), (72, 'imap://ALL/Drafts', NULL), \
             (73, 'imap://ALL/Spam', NULL), (74, 'imap://ALL/Sent', NULL); \
             INSERT INTO addresses VALUES (70, 'me@all.example', 'Me'); \
             INSERT INTO messages (ROWID, message_id, global_message_id, sender, subject, \
             date_received, mailbox, conversation_id) VALUES \
             (70, 70, 70, 1, 1, 1799150400, 70, 70), (71, 70, 70, 1, 1, 1799150400, 71, 70), \
             (72, 71, 71, 70, 1, 1799154000, 72, 70), (73, 71, 71, 70, 1, 1799154000, 71, 70), \
             (74, 72, 72, 1, 3, 1799154000, 73, 0), (75, 72, 72, 1, 3, 1799154000, 71, 0), \
             (76, 73, 73, 1, 5, 1799154000, 71, 0), \
             (78, 74, 74, 1, 6, 1799154000, 71, 0); \
             INSERT INTO messages (ROWID, message_id, global_message_id, sender, subject, \
             date_received, mailbox, deleted) VALUES (79, 74, 74, 1, 6, 1799154000, 73, 1);";
        sql(&mail.join("MailData/Envelope Index"), all_mail);
        let account =
            "INSERT INTO ZACCOUNT (ZIDENTIFIER, ZUSERNAME) VALUES ('ALL', 'me@all.example');";
        sql(&home.join("Library/Accounts/Accounts4.sqlite"), account);
        let all_mail = || week("UTC", json!({"accounts": ["ALL"]}));
        // The last one was junk, and isn't any more.
        assert_eq!(all_mail(), ["No id A", "No id B", "Trip form"]);
        // Thrown away, and "All Mail" still has it.
        let index_file = mail.join("MailData/Envelope Index");
        sql(
            &index_file,
            "UPDATE messages SET deleted = 1 WHERE ROWID = 72;",
        );
        assert_eq!(all_mail(), ["No id A", "No id B", "Trip form"]);
        let sent = "INSERT INTO messages (ROWID, message_id, global_message_id, sender, subject, \
             date_received, mailbox, conversation_id) VALUES (77, 71, 71, 70, 1, 1799154000, 74, 70);";
        sql(&mail.join("MailData/Envelope Index"), sent);
        assert_eq!(all_mail(), ["No id A", "No id B", "+Trip form"]);

        // An Exchange server's inbox has a name in its own language; where Koda doesn't
        // know it, nothing is said to be elsewhere.
        for (inbox, waiting) in [
            ("Posteingang", vec!["Trip form"]),
            ("Innboks", vec!["No id A", "Trip form"]),
        ] {
            let work = format!(
                "INSERT OR REPLACE INTO mailboxes VALUES (30, 'ews://WORK/{inbox}', NULL), \
                 (31, 'ews://WORK/Archiv', NULL); \
                 INSERT OR REPLACE INTO messages (ROWID, message_id, global_message_id, sender, \
                 subject, date_received, mailbox) VALUES (50, 50, 3, 1, 1, 1799154000, 30), \
                 (51, 51, 4, 1, 5, 1799163600, 31);"
            );
            sql(&mail.join("MailData/Envelope Index"), &work);
            let inbox = json!({"accounts": ["WORK"], "inbox": true});
            assert_eq!(week("UTC", inbox), waiting);
        }
        assert!(week("UTC", json!({"accounts": []})).is_empty());
        // The days are the user's: January 10 ends six hours later in Chicago.
        let there = week("America/Chicago", json!({"accounts": ["MINE"]}));
        assert_eq!(there.len(), all.len() + 1);
        assert_eq!(there[0], "Trip form");

        // 7 is a copy whose file isn't there, 11 another account's, 18 has its file only
        // in that one, 10 is junk, and 16 isn't the same as 17 for having no id either.
        let ids = [7, 11, 18, 10, 16, 17, 123456];
        let texts = ask(json!({"do": "mailTexts", "accounts": ["MINE"], "ids": ids}));
        let texts: Vec<MacEmailText> = serde_json::from_value(texts["texts"].clone()).unwrap();
        let ids: Vec<i64> = texts.iter().map(|one| one.id).collect();
        assert_eq!(ids, [7, 17, 123456]);
        let source = base64::Engine::decode(&base64::prelude::BASE64_STANDARD, &texts[0].source);
        assert_eq!(source.unwrap(), message.as_bytes());
    }

    /// Messages' own store, made up: words however macOS keeps them, people by their
    /// names in Contacts, and no reactions, notes, junk or what was taken back.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_carried_reader_reads_messages() {
        let dir = tempfile::tempdir().unwrap();
        let program = write_out(&dir.path().join("reader"), FILES).unwrap();
        let home = dir.path().join("home");
        let store = include_str!("../tests/mac/messages.sql");
        sql(&home.join("Library/Messages/chat.db"), store);
        let book = home.join("Library/Application Support/AddressBook/Sources/A");
        let contacts = include_str!("../tests/mac/contacts.sql");
        sql(&book.join("AddressBook-v22.abcddb"), contacts);
        let week = json!({"do": "messages", "from": "2026-01-04", "to": "2026-01-10"});
        let answer = run_reader(&program, &home, week);
        let all: Vec<MacConversation> =
            serde_json::from_value(answer["conversations"].clone()).unwrap();
        let told = |one: &MacConversation| {
            let said = one.messages.iter().map(|message| {
                let from = message.from.as_deref().unwrap_or("me");
                format!("{from}: {} +{}", message.text, message.attached)
            });
            (one.with.clone(), one.answered, said.collect::<Vec<_>>())
        };
        let told: Vec<_> = all.iter().map(told).collect();
        let said = |all: &[&str]| all.iter().map(ToString::to_string).collect::<Vec<_>>();
        let long = format!("Dana Doe: {}the end +0", "Long story ".repeat(14));
        let dana = [
            "me: Hi Dana +0",
            "Dana Doe: Can we do Saturday at 2? +0",
            long.as_str(),
        ];
        let stranger = "+8615551234567";
        assert_eq!(
            told,
            [
                (
                    "Carpool".into(),
                    true,
                    said(&["Sam: Who drives? +0", "Sam: I drive +0", "me:  +1"])
                ),
                ("Dana Doe".into(), false, said(&dana)),
                (
                    stranger.into(),
                    false,
                    said(&["+8615551234567: WIN NOW +0"])
                ),
                (
                    "Claire".into(),
                    false,
                    said(&["Claire: Tu viens ? +0", "Claire:  +0"])
                ),
                (
                    "Al or Alex Roe or Kim Roe".into(),
                    false,
                    said(&[
                        "Al or Alex Roe or Kim Roe: Tea? +0",
                        "Al or Alex Roe or Kim Roe: And cake? +0"
                    ])
                ),
            ]
        );
        assert_eq!(all[0].people, ["Dana Doe", "Sam"]);
        // Only Dana's last one, and none of the user's own.
        let unread = all.iter().flat_map(|one| &one.messages);
        let unread: Vec<_> = unread
            .filter(|one| one.unread)
            .map(|one| &one.date)
            .collect();
        assert_eq!(unread, ["2026-01-05T12:03:00Z"]);
        // Of the user's own since the last word, the latest that they left there.
        let reactions: Vec<_> = all.iter().map(|one| one.reaction.as_deref()).collect();
        assert_eq!(reactions, [None, Some("a thumbs up"), None, None, None]);
        // Told with the message they are to, the last of each person that is still there.
        let to = |talk: usize, message: usize| {
            let there = all[talk].messages[message].reactions.iter();
            let one = |one: &MacReaction| (one.from.clone(), one.with.clone());
            there.map(one).collect::<Vec<_>>()
        };
        let dana = Some("Dana Doe".to_string());
        assert_eq!(to(0, 0), []);
        let laugh = (dana.clone(), "a laugh".into());
        let max = (Some("Max".into()), "a heart".into());
        assert_eq!(to(0, 1), [laugh, (None, "\u{1f389}".into()), max]);
        assert_eq!(to(1, 0), [(dana, "a heart".into())]);
        assert_eq!(to(1, 2), [(None, "a thumbs up".into())]);
        assert_eq!(answer["nameless"], false);
        assert!(all[0].group && all[0].link.is_empty());
        assert_eq!(all[1].addresses, ["+15551234567", "dana@example.com"]);
        assert_eq!(all[1].link, "imessage://+15551234567");
        assert!(all[2].unknown_sender && !all[1].unknown_sender);
        assert_eq!(all[1].messages[0].date, "2026-01-05T12:00:00Z");
        let later = json!({"do": "messages", "from": "2026-01-18", "to": "2026-01-24"});
        let later = run_reader(&program, &home, later)["conversations"].clone();
        let later: Vec<MacConversation> = serde_json::from_value(later).unwrap();
        let later: Vec<_> = later
            .iter()
            .map(|one| (one.with.as_str(), one.answered, one.reaction.as_deref()))
            .collect();
        assert_eq!(
            later,
            [
                ("Lee E Poe", true, None),
                ("Pat & Robin", true, None),
                ("Pat or Pat & Robin", false, None),
            ]
        );
        // An older macOS, without reactions of any emoji.
        let store = home.join("Library/Messages/chat.db");
        sql(
            &store,
            "ALTER TABLE message DROP COLUMN associated_message_emoji;",
        );
        let week = json!({"do": "messages", "from": "2026-01-04", "to": "2026-01-10"});
        let old = run_reader(&program, &home, week)["conversations"][0].clone();
        assert_eq!(old["messages"][1]["reactions"][1]["with"], "an emoji");
        let broken = home.join("Library/Application Support/AddressBook/Sources/B");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("AddressBook-v22.abcddb"), "not a database").unwrap();
        let week = json!({"do": "messages", "from": "2026-01-04", "to": "2026-01-10"});
        assert_eq!(run_reader(&program, &home, week)["nameless"], true);
        let days = |from: &str, to: &str| {
            let days = json!({"do": "messages", "from": from, "to": to});
            run_reader(&program, &home, days)["conversations"].clone()
        };
        // The last day counts whole, and the last word also where it is of another day.
        assert_eq!(
            days("2026-01-04", "2026-01-06").as_array().unwrap().len(),
            5
        );
        let old = &days("2025-09-01", "2025-09-30")[0];
        assert_eq!(old["messages"][0]["text"], "OLD");
        assert_eq!(old["answered"], false);
        let carpool = home.join("Library/Messages/chat.db");
        let answer = "INSERT INTO message (ROWID, text, handle_id, date, is_from_me) \
             VALUES (30, 'Yes!', 0, 789464000000000000, 1); \
             INSERT INTO chat_message_join VALUES (4, 30);";
        sql(&carpool, answer);
        // Answered at her address, what she asked from her number.
        assert_eq!(days("2025-09-01", "2025-09-30")[0]["answered"], true);
    }

    #[test]
    fn an_email_is_read_in_words() {
        let source = "From: =?utf-8?q?Jos=C3=A9?= <jose@example.com>\r\n\
            To: Me <me@example.com>, you@example.com\r\n\
            Date: Tue, 5 Jan 2027 08:00:00 -0600\r\nSubject: =?utf-8?b?w5xiZXI=?=\r\n\
            MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
            --b\r\nContent-Type: text/html; charset=utf-8\r\n\
            Content-Transfer-Encoding: quoted-printable\r\n\r\n\
            <style>p{}</style><p>Caf=C3=A9 at 8</p>\r\n\
            --b\r\nContent-Type: application/pdf\r\n\
            Content-Disposition: attachment; filename=form.pdf\r\n\r\nJVBERi0=\r\n--b--\r\n";
        let email = email_text(3, source.as_bytes(), false);
        assert_eq!(email.from, "Jos\u{e9} <jose@example.com>");
        assert_eq!(email.to, "Me <me@example.com>, you@example.com");
        assert_eq!(email.subject, "\u{dc}ber");
        assert_eq!(email.date, "2027-01-05T08:00:00-06:00");
        assert_eq!(email.text.trim(), "Caf\u{e9} at 8");
        assert_eq!(email.attached, ["form.pdf"]);
        let read = |source: &[u8]| email_text(3, source, true);
        // Chinese, as gb2312 has it.
        let chinese = [
            &b"Content-Type: text/plain; charset=gb2312\r\n\r\n"[..],
            &[0xc4, 0xe3, 0xba, 0xc3],
        ];
        assert_eq!(read(&chinese.concat()).text.trim(), "\u{4f60}\u{597d}");
        let two = |plain: &str, page: &str| {
            let email = format!(
                "MIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=b\r\n\r\n\
                 --b\r\nContent-Type: text/plain\r\n\r\n{plain}\r\n\
                 --b\r\nContent-Type: text/html\r\n\r\n{page}\r\n--b--\r\n"
            );
            read(email.as_bytes()).text.trim().to_string()
        };
        assert_eq!(two(" ", "<p>Due Wednesday</p>"), "Due Wednesday");
        assert_eq!(
            two("Due Wednesday", "<p>Due <b>Wednesday</b></p>"),
            "Due Wednesday"
        );
        let long = "The form is due on Wednesday, says the school. ".repeat(6);
        let page = two("Your client has no HTML.", &format!("<p>{long}</p>"));
        assert_eq!(page, long.trim());
        let forwarded = "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
            --b\r\nContent-Type: text/plain\r\n\r\nSee below\r\n\
            --b\r\nContent-Type: message/rfc822\r\n\r\nSubject: x\r\n\r\ny\r\n--b--\r\n";
        let forwarded = read(forwarded.as_bytes());
        assert_eq!(forwarded.attached, ["a forwarded email"]);
        let picture = "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
            --b\r\nContent-Type: text/plain\r\n\r\n\r\n\
            --b\r\nContent-Type: image/jpeg\r\n\
            Content-Disposition: inline; filename=form.jpg\r\n\r\nxx\r\n\
            --b\r\nContent-Type: text/plain\r\n\r\nSent from my phone\r\n--b--\r\n";
        let picture = read(picture.as_bytes());
        assert_eq!(picture.attached, ["form.jpg"]);
        assert_eq!(picture.text.trim(), "Sent from my phone");
        assert!(read(b"Subject: x\r\n\r\nvery long").cut);
    }

    #[test]
    fn it_is_written_once_and_again_when_it_differs() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("reader");
        let first: &[(&str, &[u8])] = &[(PROGRAM, b"one"), ("Contents/Info.plist", b"plist")];
        let program = write_out(&folder, first).unwrap();
        assert_eq!(std::fs::read(&program).unwrap(), b"one");
        let made = |path: &Path| std::fs::metadata(path).unwrap().modified().unwrap();
        let before = made(&program);
        write_out(&folder, first).unwrap();
        assert_eq!(made(&program), before, "left as it was");
        // An update's, or one that something changed.
        let second: &[(&str, &[u8])] = &[(PROGRAM, b"two"), ("Contents/Info.plist", b"plist")];
        write_out(&folder, second).unwrap();
        assert_eq!(std::fs::read(&program).unwrap(), b"two");
        let left = std::fs::read_dir(&folder).unwrap().count();
        assert_eq!(left, 1, "nothing is left beside it");
    }
}
