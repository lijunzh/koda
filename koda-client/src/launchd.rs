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
//!
//! `launchctl` is taken from the `PATH`, where every Mac has it.

use std::path::{Path, PathBuf};

/// The service's name.
pub const LABEL: &str = "io.github.lijunzh.koda.serve";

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
        let read = tokio::process::Command::new("/usr/bin/plutil")
            .args(["-convert", "json", "-o", "-", "--"])
            .arg(&plist)
            .output()
            .await
            .ok()?;
        let job: serde_json::Value = serde_json::from_slice(&read.stdout).ok()?;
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
                 {}; to work without it, rerun with --no-daemon.",
                self.program.display(),
                self.plist.display()
            )
        };
        let out = tokio::process::Command::new(&self.program)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .output()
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
        let domain = domain();
        let service = format!("{domain}/{LABEL}");
        if launchctl(&["kickstart", &service]).await.is_ok() {
            return Ok(());
        }
        let plist = self.plist.to_string_lossy();
        let Err(e) = launchctl(&["bootstrap", &domain, &plist]).await else {
            return Ok(());
        };
        // Another koda may have loaded it since, which launchd refuses to do
        // twice.
        launchctl(&["kickstart", &service]).await.map_err(|_| {
            format!(
                "launchd didn't start Koda's server ({plist}): {e}. To work without it, rerun \
                 with --no-daemon."
            )
        })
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

/// Run `launchctl` with `args`: what it said, when it failed.
async fn launchctl(args: &[&str]) -> Result<(), String> {
    let out = tokio::process::Command::new("launchctl")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| format!("couldn't run launchctl: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(if said.is_empty() {
        format!("launchctl {} failed ({})", args[0], out.status)
    } else {
        said
    })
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
