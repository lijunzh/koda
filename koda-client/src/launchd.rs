//! Koda's shared server as a launchd service: macOS starts it at login and
//! again after a crash, so it is there with no client around (once the
//! user is logged in, which is when macOS loads LaunchAgents). Codex's
//! daemon is a detached process its next client starts again; an always-on
//! Mac needs one that comes back after a reboot on its own.
//!
//! The service is a LaunchAgent named [`LABEL`], which runs `koda serve
//! --managed --listen unix://<socket>`. Its property list says which
//! socket it serves, so a client of another socket (another config folder,
//! a test) has nothing to do with it. A client never runs a server of its
//! own at that socket: it asks launchd to ([`Service::start`]).
//! [`install`] writes the property list and loads it; [`uninstall`] stops
//! the server and removes it.
//!
//! `launchctl` is taken from the `PATH`, where every Mac has it.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// The service's name.
pub const LABEL: &str = "io.github.lijunzh.koda.serve";

/// How long launchd gives the server to stop before it kills it: as long
/// as a client replacing one waits for its running turns to end.
const EXIT_SECS: u64 = 60;

/// What `launchctl` exits with for a service that isn't loaded, and where
/// the user has no services at all, not being logged in at the screen.
const NOT_LOADED: [i32; 2] = [113, 112];

/// How long `launchctl`, `plutil` and `koda --version` have to answer.
const COMMAND_WAIT: Duration = Duration::from_secs(10);

/// Koda's server as launchd runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    plist: PathBuf,
    program: PathBuf,
}

impl Service {
    /// The service that serves `socket`, if one is installed; never
    /// anywhere but on macOS.
    pub async fn at(socket: &Path) -> Option<Self> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let plist = plist_path(Path::new(&koda_config::runtime_env::get("HOME")?));
        if !plist.exists() {
            return None;
        }
        let job = read(&plist).await?;
        let program = program_serving(&job, socket)?;
        Some(Self { plist, program })
    }

    /// The `koda` it runs.
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// The version of the `koda` it runs, which is the one it starts next,
    /// not that of a server already running.
    pub async fn version(&self) -> Result<String, String> {
        let failed = |why: String| {
            format!(
                "launchd runs Koda's server from {}, which doesn't run: {why}. The service is \
                 {}: remove it with koda serve --uninstall, or work without it with \
                 --no-daemon.",
                self.program.display(),
                self.plist.display()
            )
        };
        let out = run(tokio::process::Command::new(&self.program).arg("--version"))
            .await
            .map_err(|e| failed(e.to_string()))?;
        // `koda 0.9.5`
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .nth(1)
            .filter(|_| out.status.success())
            .map(str::to_string)
            .ok_or_else(|| failed(format!("--version gave {}", out.status)))
    }

    /// Have launchd start the server; nothing changes when it runs already.
    /// A service that isn't loaded (it was installed since login, or
    /// unloaded by hand) is loaded, which starts it.
    pub async fn start(&self) -> Result<(), String> {
        if launchctl(&["kickstart", &target()]).await.is_ok() {
            return Ok(());
        }
        let Err(e) = load(&self.plist).await else {
            return Ok(());
        };
        // Another koda may have loaded it since, which launchd refuses to do
        // twice; and when it was loaded all along, that refusal isn't why it
        // didn't start.
        let Err(why) = launchctl(&["kickstart", &target()]).await else {
            return Ok(());
        };
        let e = if loaded().await == Ok(true) {
            not_started(&self.plist, &why)
        } else {
            e
        };
        Err(format!("{e}. To work without it, rerun with --no-daemon."))
    }
}

/// What the service runs.
pub struct Install<'a> {
    /// The user's home folder.
    pub home: &'a Path,
    /// The `koda` to run, at a path that stays the same across updates.
    pub program: &'a Path,
    /// The server's socket.
    pub socket: &'a Path,
    /// Environment variables it needs beyond launchd's few (`PATH`). The
    /// property list is a plain file, so no keys.
    pub environment: Vec<(String, String)>,
}

/// How [`install`] left things.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Installed {
    /// The service is new, and loaded.
    New,
    /// It was installed just so already; it is loaded.
    Already,
}

/// Install Koda's server as a service, and load it, which starts it. One
/// installed in another way is left as it is, with an error: replacing it
/// would stop the server and the work in it.
pub async fn install(what: &Install<'_>) -> Result<Installed, String> {
    let plist = plist_path(what.home);
    let job = property_list(what);
    let existing = if plist.exists() {
        read(&plist).await
    } else {
        None
    };
    if existing.as_ref() == Some(&job) {
        if !loaded().await? {
            load(&plist).await?;
        }
        return Ok(Installed::Already);
    }
    if plist.exists() {
        return Err(format!(
            "Koda's server is installed already, with other settings ({}). To install it \
             again, first run koda serve --uninstall, which stops it and ends running turns.",
            plist.display()
        ));
    }
    if loaded().await? {
        return Err(from_elsewhere(&plist));
    }
    // launchd opens the log before the server makes this folder.
    let folder = what.socket.parent().unwrap_or(Path::new("/"));
    private_folder(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    write(&plist, &job).await?;
    if let Err(e) = load(&plist).await {
        match loaded().await {
            // An open koda loaded it already.
            Ok(true) => {}
            Ok(false) => {
                let _ = std::fs::remove_file(&plist);
                return Err(e);
            }
            // It may run: left for --uninstall, which needs the file.
            Err(_) => return Err(format!("{e}. To remove it: koda serve --uninstall")),
        }
    }
    Ok(Installed::New)
}

/// Stop the server the service runs, unload it and remove it. Whether one
/// was installed.
pub async fn uninstall(home: &Path) -> Result<bool, String> {
    let plist = plist_path(home);
    let failed = |e: std::io::Error| format!("{}: {e}", plist.display());
    // Out of the way first: an open koda that loses the server looks for it
    // again at once, and would load the service it still finds.
    let aside = plist.with_extension("removed");
    match std::fs::rename(&plist, &aside) {
        Ok(()) => {}
        // An uninstall that was cut off: this one finishes it.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && aside.exists() => {}
        // launchd has one service of this name for the user, whatever HOME
        // says: one installed from another home isn't this one's to stop.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return if loaded().await? {
                Err(from_elsewhere(&plist))
            } else {
                Ok(false)
            };
        }
        Err(e) => return Err(failed(e)),
    }
    if let Err(e) = unload().await {
        std::fs::rename(&aside, &plist).map_err(failed)?;
        return Err(e);
    }
    std::fs::remove_file(&aside).map_err(failed)?;
    Ok(true)
}

fn from_elsewhere(plist: &Path) -> String {
    format!(
        "launchd runs Koda's server from a property list other than {}. To stop that one: \
         launchctl bootout {}",
        plist.display(),
        target()
    )
}

/// Stop the service's server and unload the service, if it is loaded.
async fn unload() -> Result<(), String> {
    if !loaded().await? {
        return Ok(());
    }
    // It may answer before the server has gone, with an error that says so;
    // whether the service is still loaded tells.
    let said = launchctl(&["bootout", &target()]).await;
    let deadline = Instant::now() + Duration::from_secs(EXIT_SECS + 5);
    while loaded().await? {
        if Instant::now() >= deadline {
            return Err(format!(
                "launchd didn't stop Koda's server: {}",
                said.err().unwrap_or_else(|| "it is still loaded".into())
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(())
}

/// The service's property list, as launchd.plist(5) describes it.
fn property_list(what: &Install<'_>) -> serde_json::Value {
    let log = what.socket.with_file_name("serve.log");
    let environment: serde_json::Map<String, serde_json::Value> = what
        .environment
        .iter()
        .map(|(name, value)| (name.clone(), value.as_str().into()))
        .collect();
    serde_json::json!({
        "Label": LABEL,
        "ProgramArguments": [
            what.program,
            "serve",
            "--managed",
            "--listen",
            format!("unix://{}", what.socket.display()),
            "--project-root",
            what.home,
        ],
        "EnvironmentVariables": environment,
        "RunAtLoad": true,
        // Started again after an update (75), a failure or a crash, and not
        // after a stop (0).
        "KeepAlive": {"SuccessfulExit": false},
        // Without it launchd slows down the CPU and disk use of the server
        // and of every command it runs.
        "ProcessType": "Interactive",
        "ExitTimeOut": EXIT_SECS,
        "StandardOutPath": log,
        "StandardErrorPath": log,
    })
}

/// Make `folder` one only the user can use, unless it exists.
fn private_folder(folder: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)
}

/// The property list at `plist`, as JSON.
async fn read(plist: &Path) -> Option<serde_json::Value> {
    let mut plutil = tokio::process::Command::new("/usr/bin/plutil");
    plutil
        .args(["-convert", "json", "-o", "-", "--"])
        .arg(plist);
    let read = run(&mut plutil).await.ok()?;
    serde_json::from_slice(&read.stdout).ok()
}

/// Run a command that answers at once, giving up on one that doesn't.
async fn run(command: &mut tokio::process::Command) -> std::io::Result<std::process::Output> {
    let output = command.stdin(Stdio::null()).kill_on_drop(true).output();
    tokio::time::timeout(COMMAND_WAIT, output)
        .await
        .map_err(|_| {
            let secs = COMMAND_WAIT.as_secs();
            std::io::Error::other(format!("it didn't answer within {secs} s"))
        })?
}

/// Write `job` as the property list at `plist`, whole or not at all.
async fn write(plist: &Path, job: &serde_json::Value) -> Result<(), String> {
    let failed = |e: String| format!("couldn't write {}: {e}", plist.display());
    let folder = plist.parent().unwrap_or(Path::new("/"));
    std::fs::create_dir_all(folder).map_err(|e| failed(e.to_string()))?;
    let new = plist.with_extension(format!("new-{}", std::process::id()));
    let written = async {
        std::fs::write(&new, job.to_string()).map_err(|e| e.to_string())?;
        let mut plutil = tokio::process::Command::new("/usr/bin/plutil");
        plutil.args(["-convert", "xml1", "--"]).arg(&new);
        let converted = run(&mut plutil).await.map_err(|e| e.to_string())?;
        if !converted.status.success() {
            return Err(String::from_utf8_lossy(&converted.stdout)
                .trim()
                .to_string());
        }
        // launchd refuses one that others can write.
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o644);
        std::fs::set_permissions(&new, mode).map_err(|e| e.to_string())?;
        std::fs::rename(&new, plist).map_err(|e| e.to_string())
    }
    .await;
    if written.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    written.map_err(failed)
}

/// Load the service at `plist`, which starts it.
async fn load(plist: &Path) -> Result<(), String> {
    launchctl(&["bootstrap", &domain(), &plist.to_string_lossy()])
        .await
        .map_err(|e| not_started(plist, &e))
}

fn not_started(plist: &Path, why: &str) -> String {
    format!(
        "launchd didn't start Koda's server ({}): {why}",
        plist.display()
    )
}

/// Whether launchd has the service loaded, running or not. An error when
/// it doesn't say, which mustn't pass for "no".
async fn loaded() -> Result<bool, String> {
    let out = run(tokio::process::Command::new("launchctl").args(["print", &target()]))
        .await
        .map_err(|e| format!("couldn't ask launchd about Koda's server: {e}"))?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(code) if NOT_LOADED.contains(&code) => Ok(false),
        _ => Err(format!(
            "couldn't ask launchd about Koda's server: {}",
            failure("print", &out)
        )),
    }
}

/// Where the service's property list is, under the user's home folder.
pub fn plist_path(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents")
        .join(format!("{LABEL}.plist"))
}

/// The `koda` that `job`, a property list, runs to serve `socket`.
fn program_serving(job: &serde_json::Value, socket: &Path) -> Option<PathBuf> {
    let arguments = job["ProgramArguments"].as_array()?;
    let listens = format!("unix://{}", socket.display());
    arguments
        .windows(2)
        .any(|pair| pair[0] == "--listen" && pair[1] == listens.as_str())
        .then(|| arguments[0].as_str().map(PathBuf::from))?
}

/// The logged-in user's services.
fn domain() -> String {
    // SAFETY: getuid can't fail and touches no memory.
    format!("gui/{}", unsafe { libc::getuid() })
}

/// The service, as `launchctl` names it.
fn target() -> String {
    format!("{}/{LABEL}", domain())
}

/// Run `launchctl` with `args`: what it said, when it failed.
async fn launchctl(args: &[&str]) -> Result<(), String> {
    let out = run(tokio::process::Command::new("launchctl").args(args))
        .await
        .map_err(|e| format!("couldn't run launchctl: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    Err(failure(args[0], &out))
}

/// Why `launchctl command` failed.
fn failure(command: &str, out: &std::process::Output) -> String {
    let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if said.is_empty() {
        format!("launchctl {command} failed ({})", out.status)
    } else {
        said
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_is_the_one_that_serves_the_socket() {
        let job = |arguments: serde_json::Value| serde_json::json!({"ProgramArguments": arguments});
        let ours = serde_json::json!(["/opt/koda", "serve", "--managed", "--listen", "unix:///s"]);
        for (arguments, program) in [
            (ours, Some("/opt/koda")),
            // Another config folder's server, and one that doesn't say.
            (
                serde_json::json!(["/opt/koda", "serve", "--listen", "unix:///s2"]),
                None,
            ),
            (serde_json::json!(["/opt/koda", "serve", "--managed"]), None),
            (serde_json::json!([]), None),
            (serde_json::Value::Null, None),
        ] {
            assert_eq!(
                program_serving(&job(arguments.clone()), Path::new("/s")),
                program.map(PathBuf::from),
                "{arguments}"
            );
        }
    }
}
