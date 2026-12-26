//! The TUI's update check, its own as Codex's TUI runs its own
//! (`updates.rs`): a non-blocking startup check for a newer `koda-cli`.
//!
//! Spawns a background task that queries crates.io for `koda-cli`.
//! If a newer version exists, prints a one-line hint after the banner.
//! Never blocks startup — the REPL is ready immediately.
//!
//! ## Behavior
//!
//! - Runs once per session at startup
//! - Timeout: 3 seconds (fails silently on slow networks)
//! - Compares `semver::Version` of current binary vs latest on crates.io
//! - Shows: `✨ Update available: 0.2.1 → 0.3.0  (brew upgrade koda)`, with the
//!   command that fits how this `koda` was installed

use std::path::Path;
use std::time::Duration;

/// The manual's page on installing, for a `koda` that neither Homebrew nor Cargo
/// put where it is.
const INSTALLATION_PAGE: &str = "https://lijunzh.github.io/koda/installation.html";
const CRATES_IO_URL: &str = "https://crates.io/api/v1/crates/koda-cli";
const CHECK_TIMEOUT: Duration = Duration::from_secs(3);

/// Spawn a background version check. Returns a handle that can be awaited.
pub fn spawn_version_check() -> tokio::task::JoinHandle<Option<String>> {
    tokio::spawn(async move { check_latest_version().await })
}

/// Check whether `latest` is newer than the current version.
/// Returns `Some((current, latest))` if an update is available.
pub fn update_available(latest: &str) -> Option<(&'static str, String)> {
    let current = env!("CARGO_PKG_VERSION");
    if latest != current && is_newer(latest, current) {
        Some((current, latest.to_string()))
    } else {
        None
    }
}

/// How to update this `koda`.
pub fn how_to_update() -> &'static str {
    // Homebrew's `bin` holds links into its Cellar.
    let exe = std::env::current_exe().and_then(|exe| exe.canonicalize());
    exe.map_or(INSTALLATION_PAGE, |exe| how_to_update_at(&exe))
}

/// How to update the `koda` at `exe`, going by where it is, as Codex does: the
/// command of what installed it, else the page that has them all.
///
/// By Homebrew's Cellar, where Codex goes by `/opt/homebrew` and `/usr/local`:
/// Koda has a Homebrew install on Linux too, and a release archive may be
/// unpacked in `/usr/local`.
fn how_to_update_at(exe: &Path) -> &'static str {
    let within = |folders: &[&str]| {
        let parts: Vec<_> = exe.iter().collect();
        parts.windows(folders.len()).any(|part| part == folders)
    };
    if within(&["Cellar", "koda"]) {
        "brew upgrade koda"
    } else if within(&[".cargo", "bin"]) {
        "cargo install koda-cli --locked"
    } else {
        INSTALLATION_PAGE
    }
}

/// Query crates.io for the latest version.
async fn check_latest_version() -> Option<String> {
    let client = reqwest::Client::builder()
        .timeout(CHECK_TIMEOUT)
        .build()
        .ok()?;

    let resp = client
        .get(CRATES_IO_URL)
        .header(
            "User-Agent",
            format!("Koda/{} (version-check)", env!("CARGO_PKG_VERSION")),
        )
        .send()
        .await
        .ok()?;

    if !resp.status().is_success() {
        return None;
    }

    let body: serde_json::Value = resp.json().await.ok()?;
    body.get("crate")?
        .get("max_version")?
        .as_str()
        .map(|s| s.to_string())
}

/// Simple semver comparison: is `a` newer than `b`?
fn is_newer(a: &str, b: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> { s.split('.').filter_map(|p| p.parse().ok()).collect() };
    let va = parse(a);
    let vb = parse(b);
    va > vb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_newer() {
        assert!(is_newer("0.2.0", "0.1.0"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(is_newer("0.1.1", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
    }

    #[test]
    fn test_is_newer_same_version() {
        assert!(!is_newer("0.1.0", "0.1.0"));
    }

    #[test]
    fn test_is_newer_single_component() {
        assert!(is_newer("2", "1"));
        assert!(!is_newer("1", "2"));
    }

    #[test]
    fn test_is_newer_patch_only() {
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(!is_newer("0.1.9", "0.1.10"));
    }

    #[test]
    fn the_notice_goes_by_where_koda_is() {
        let cargo = "cargo install koda-cli --locked";
        for (exe, how) in [
            (
                "/opt/homebrew/Cellar/koda/0.9.13/bin/koda",
                "brew upgrade koda",
            ),
            (
                "/usr/local/Cellar/koda/0.9.13/bin/koda",
                "brew upgrade koda",
            ),
            (
                "/home/linuxbrew/.linuxbrew/Cellar/koda/0.9.13/bin/koda",
                "brew upgrade koda",
            ),
            ("/Users/me/.cargo/bin/koda", cargo),
            ("/usr/local/bin/koda", INSTALLATION_PAGE),
            ("/Users/me/repo/koda/target/release/koda", INSTALLATION_PAGE),
        ] {
            assert_eq!(how_to_update_at(Path::new(exe)), how, "{exe}");
        }
    }

    #[test]
    fn test_update_available_same_version_returns_none() {
        let current = env!("CARGO_PKG_VERSION");
        // Same version → no update
        assert!(update_available(current).is_none());
    }

    #[test]
    fn test_update_available_older_version_returns_none() {
        // "0.0.1" is almost certainly older than any real build
        assert!(update_available("0.0.1").is_none());
    }

    #[test]
    fn test_update_available_future_version_returns_some() {
        // "999.0.0" is always newer than any real build
        let result = update_available("999.0.0");
        assert!(result.is_some());
        let (current, latest) = result.unwrap();
        assert_eq!(latest, "999.0.0");
        assert_eq!(current, env!("CARGO_PKG_VERSION"));
    }
}
