//! The program that reads what the Mac's own apps keep (`mac/Reader.swift`):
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

use koda_core::mac_apps::CalendarEvent;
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

#[derive(Debug, Deserialize)]
struct Answer {
    access: Option<MacAppAccess>,
    calendars: Option<Vec<MacCalendar>>,
    events: Option<Vec<MacEvent>>,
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

    async fn ask(&self, question: Value, within: Duration) -> Result<Answer, String> {
        let program = self.program().await?;
        let answered = tokio::time::timeout(within, run(&program, question.to_string()));
        let answer = match answered.await {
            Ok(answer) => answer.map_err(|e| format!("the reader didn't run: {e}"))?,
            Err(_) => return Err("the reader took too long".into()),
        };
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

/// Start it, ask, and take what it answers.
async fn run(program: &Path, question: String) -> std::io::Result<Vec<u8>> {
    let mut command = tokio::process::Command::new(program);
    // Koda's own environment can hold keys, which it has no use for.
    command.env_clear();
    for name in ["HOME", "USER", "LOGNAME", "TMPDIR", "PATH", "LANG", "TZ"] {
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
        assert_eq!(FILES.len(), 4, "see the build's warning");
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
        let wrong = reader.ask(json!({"do": "sing"}), TO_READ).await;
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
