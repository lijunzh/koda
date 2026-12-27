//! OAuth sign-in for streamable HTTP MCP servers, as `codex mcp login`
//! signs in (`codex-rs/rmcp-client/src/perform_oauth_login.rs`).
//!
//! rmcp's `auth` feature does the protocol: it discovers the server's
//! authorization server (RFC 9728, RFC 8414), registers Koda as a client
//! where the server allows it (Dynamic Client Registration, or a Client ID
//! Metadata Document), runs the authorization-code flow with PKCE, and
//! refreshes the access token when it expires. Koda adds:
//!
//! - **The callback:** a one-shot listener on `127.0.0.1`, on a port the OS
//!   picks, for the browser's redirect.
//! - **Where tokens live:** one file per server and address,
//!   `~/.config/koda/mcp_oauth/<server>-<hash>.json`, readable by the user
//!   only, as Codex falls back to `~/.codex/.credentials.json` without a
//!   keyring and keys each server's entry by its name and a hash of its
//!   address: a name used again for another address has no sign-in there.
//!   Koda's API keys live in the same folder (`db/koda.db`).
//! - **Connecting:** a server with stored tokens and no bearer token is
//!   reached through rmcp's `AuthClient`, which adds the token to each
//!   request and refreshes it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use rmcp::transport::auth::{
    AuthClient, AuthError, AuthorizationManager, AuthorizationRequest, CredentialRefreshGuard,
    CredentialStore, OAuthState, StoredCredentials,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::manager::{address_only, scrubbed};

/// How long the browser has to come back.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

/// The file that holds `server`'s tokens for address `url`.
pub fn credentials_path(server: &str, url: &str) -> Result<PathBuf> {
    use sha2::{Digest, Sha256};
    let name: String = server
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    // Codex's key: the first 16 hex digits of the address's SHA-256.
    let digest = Sha256::digest(url.as_bytes());
    let hash: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    Ok(koda_config::config_dir()?
        .join("mcp_oauth")
        .join(format!("{name}-{hash}.json")))
}

/// Whether Koda holds tokens for `server` at `url`.
pub fn has_credentials(server: &str, url: &str) -> bool {
    credentials_path(server, url).is_ok_and(|path| path.is_file())
}

/// Forget `server`'s tokens for `url`, and any an earlier Koda stored under
/// the name alone. Returns whether there were any.
pub fn logout(server: &str, url: &str) -> Result<bool> {
    let path = credentials_path(server, url)?;
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let (name, _hash) = stem.rsplit_once('-').unwrap_or((&stem, ""));
    let old = path.with_file_name(format!("{name}.json"));
    let removed_old = std::fs::remove_file(&old).is_ok();
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(removed_old),
        Err(e) => Err(e).with_context(|| format!("couldn't remove {}", path.display())),
    }
}

/// Tokens in a file only the user can read. Every thread has its own
/// connection to a server, and they share the file.
#[derive(Clone)]
struct FileStore {
    path: PathBuf,
    /// The lock for renewing, when this store has taken it ahead
    /// ([`renewed_by_one`]).
    held: Arc<Mutex<Option<std::fs::File>>>,
}

/// How long another may take to renew a sign-in: Codex's limit.
const LOCK_WAIT: Duration = Duration::from_secs(60);
/// How often a lock that another holds is tried again.
const LOCK_RETRY: Duration = Duration::from_millis(50);

impl FileStore {
    fn new(server: &str, url: &str) -> Result<Self> {
        Ok(Self {
            path: credentials_path(server, url)?,
            held: Arc::default(),
        })
    }

    /// The lock for renewing these tokens, once no other thread or Koda has
    /// it. It goes with the file returned.
    async fn lock(&self) -> std::io::Result<std::fs::File> {
        private_folder(&self.path)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(self.path.with_extension("lock"))?;
        let asked = tokio::time::Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) if asked.elapsed() > LOCK_WAIT => {
                    return Err(std::io::Error::other(
                        "another Koda has been renewing this sign-in for a minute",
                    ));
                }
                Err(std::fs::TryLockError::WouldBlock) => tokio::time::sleep(LOCK_RETRY).await,
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
            }
        }
    }

    /// Whether the access token is one that rmcp would renew before a request:
    /// it does so in the token's last half minute. The minute here leaves room.
    async fn runs_out_soon(&self) -> bool {
        let Ok(Some(stored)) = self.load().await else {
            return false;
        };
        let lasts = serde_json::to_value(&stored.token_response)
            .ok()
            .and_then(|token| token.get("expires_in")?.as_u64());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        match (stored.token_received_at, lasts) {
            (Some(received), Some(lasts)) => {
                received.saturating_add(lasts) < now.as_secs().saturating_add(60)
            }
            _ => false,
        }
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Option<std::fs::File>> {
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn store_error(e: impl std::fmt::Display) -> AuthError {
    AuthError::InternalError(format!("MCP credentials: {e}"))
}

#[async_trait::async_trait]
impl CredentialStore for FileStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        match tokio::fs::read_to_string(&self.path).await {
            Ok(text) => serde_json::from_str(&text).map(Some).map_err(store_error),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(store_error(e)),
        }
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        let text = serde_json::to_string_pretty(&credentials).map_err(store_error)?;
        write_private(&self.path, &text).map_err(store_error)
    }

    /// Keeps the file. rmcp clears a store when the authorization server it
    /// finds isn't the one that issued the tokens, and a proxy that answers
    /// 403 for the server looks like that too. It doesn't use the tokens then;
    /// the next connection tries them again, the next sign-in replaces them,
    /// and [`logout`] forgets them. Codex gives rmcp a copy to clear.
    async fn clear(&self) -> Result<(), AuthError> {
        Ok(())
    }

    /// One renews at a time: a server that gives a new refresh token with each
    /// access token refuses the old one, and a second renewal with it would end
    /// the sign-in. rmcp reads the store again once it has this.
    async fn acquire_refresh_guard(&self) -> Result<Option<CredentialRefreshGuard>, AuthError> {
        let ahead = self.held().take();
        let lock = match ahead {
            Some(lock) => lock,
            None => self.lock().await.map_err(store_error)?,
        };
        Ok(Some(CredentialRefreshGuard::new(lock)))
    }
}

/// Make `path`'s folder, for the user only.
fn private_folder(path: &Path) -> std::io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no parent folder"))?;
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Write `text` to `path` through a temporary file of its own, user-only.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    private_folder(path)?;
    let write = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}-{write}.tmp", std::process::id()));
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        std::io::Write::write_all(&mut file, text.as_bytes())?;
    }
    std::fs::rename(&tmp, path)
}

/// A sign-in under way: the page to open, and the wait for the browser.
pub struct Login {
    /// The authorization server's page, to open in a browser.
    pub authorization_url: String,
    done: tokio::task::JoinHandle<Result<()>>,
}

impl Login {
    /// Wait for the browser to come back and the tokens to be stored.
    pub async fn wait(self) -> Result<()> {
        self.done
            .await
            .map_err(|e| anyhow!("{e}"))?
            .map_err(scrubbed)
    }
}

/// Start signing in to the MCP server `server` at `url`, asking for
/// `scopes`; with none, rmcp asks for what the server advertises. A private,
/// loopback or link-local URL is refused, as connecting to it is.
pub async fn login(server: &str, url: &str, scopes: &[String]) -> Result<Login> {
    if !koda_sandbox::url_guard::is_safe_url(url) {
        bail!(
            "{server}'s URL {} is private, loopback or link-local, which Koda doesn't connect to",
            address_only(url)
        );
    }
    login_unchecked(server, url, scopes).await
}

/// [`login`] without the address check, for tests against a local server.
pub(crate) async fn login_unchecked(server: &str, url: &str, scopes: &[String]) -> Result<Login> {
    start_login(server, url, scopes).await.map_err(scrubbed)
}

async fn start_login(server: &str, url: &str, scopes: &[String]) -> Result<Login> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("couldn't listen for the sign-in's redirect")?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");

    let mut manager = AuthorizationManager::new(url)
        .await
        .with_context(|| format!("couldn't reach {} to sign in", address_only(url)))?;
    manager.set_credential_store(FileStore::new(server, url)?);
    let mut state = OAuthState::Unauthorized(manager);
    state
        .start_authorization(
            AuthorizationRequest::new(&redirect_uri)
                .with_client_name("Koda")
                .with_scopes(scopes.iter().cloned()),
        )
        .await
        .map_err(|e| anyhow!("{server} can't start an OAuth sign-in: {e}"))?;
    let authorization_url = state
        .get_authorization_url()
        .await
        .map_err(|e| anyhow!("{e}"))?;

    let done = tokio::spawn(async move {
        let callback = tokio::time::timeout(LOGIN_TIMEOUT, callback(&listener, port))
            .await
            .map_err(|_| anyhow!("the sign-in wasn't finished within 5 minutes"))??;
        let OAuthState::Session(session) = &state else {
            bail!("the sign-in ended before the browser came back");
        };
        session
            .handle_callback_url(&callback)
            .await
            .map_err(|e| anyhow!("the sign-in failed: {e}"))?;
        state
            .complete_authorization()
            .await
            .map_err(|e| anyhow!("{e}"))?;
        Ok(())
    });
    Ok(Login {
        authorization_url,
        done,
    })
}

/// Wait for the browser's redirect to `/callback` and return the URL it came
/// to. Connections are answered side by side: a browser may open one it
/// sends nothing on, and that mustn't hold up the redirect.
async fn callback(listener: &TcpListener, port: u16) -> Result<String> {
    let mut open = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                open.spawn(answer(accepted?.0));
            }
            Some(answered) = open.join_next() => {
                if let Ok(Some(target)) = answered {
                    return Ok(format!("http://127.0.0.1:{port}{target}"));
                }
            }
        }
    }
}

/// Answer one connection: the redirect's target if it is one, after a page
/// that sends the user back to Koda. The tokens aren't fetched yet, so the
/// page doesn't say the sign-in worked.
async fn answer(mut stream: TcpStream) -> Option<String> {
    let mut buf = vec![0u8; 8192];
    let mut read = 0;
    while read < buf.len() {
        let n = stream.read(&mut buf[read..]).await.ok()?;
        if n == 0 {
            break;
        }
        read += n;
        if buf[..read].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let request = String::from_utf8_lossy(&buf[..read]);
    let target = request
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("GET "))
        .and_then(|rest| rest.split(' ').next())
        .unwrap_or("");
    if target.split('?').next() != Some("/callback") {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        return None;
    }
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{CALLBACK_PAGE}",
        CALLBACK_PAGE.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
    Some(target.to_string())
}

const CALLBACK_PAGE: &str = "<html><body><p>Go back to Koda, which says whether the sign-in \
                             worked. You can close this tab.</p></body></html>";

/// An HTTP client that signs each request with `server`'s stored token and
/// refreshes it, or `None` when Koda holds no tokens for it.
pub(crate) async fn authorized_client(
    server: &str,
    url: &str,
    http: reqwest::Client,
) -> Result<Option<AuthClient<reqwest::Client>>> {
    if !has_credentials(server, url) {
        return Ok(None);
    }
    let mut manager = AuthorizationManager::new(url)
        .await
        .map_err(|e| anyhow!("{e}"))?;
    let store = FileStore::new(server, url)?;
    manager.set_credential_store(store.clone());
    let found = manager.initialize_from_store().await.map_err(|e| {
        anyhow!("{server}'s stored sign-in can't be used ({e}); run `koda mcp login {server}`")
    })?;
    if found && store.runs_out_soon().await {
        renewed_by_one(&store, &manager).await;
    }
    Ok(found.then(|| AuthClient::new(http, manager)))
}

/// Renew an access token that has run out, unless another thread is at it: then
/// this one waits, and finds the new token in the store. Without this each of
/// several threads that connect together would renew it in turn.
async fn renewed_by_one(store: &FileStore, manager: &AuthorizationManager) {
    match store.lock().await {
        Ok(lock) => *store.held() = Some(lock),
        Err(e) => {
            tracing::warn!("couldn't lock an MCP sign-in: {e}");
            return;
        }
    }
    // Refused or not, the first request says so.
    if let Err(e) = manager.get_access_token().await {
        tracing::debug!("couldn't renew an MCP sign-in: {e}");
    }
    store.held().take();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_name_becomes_a_safe_file_name() {
        let path = credentials_path("../evil server", "https://x.test/mcp").unwrap();
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(file.starts_with("___evil_server-"), "{file}");
        assert!(path.parent().unwrap().ends_with("mcp_oauth"));
    }

    /// Signing out also forgets a sign-in an earlier Koda stored under the
    /// server's name alone, whose refresh token still works.
    #[test]
    fn logout_forgets_a_sign_in_stored_by_name_alone() {
        let home = tempfile::tempdir().unwrap();
        koda_config::runtime_env::set("XDG_CONFIG_HOME", home.path().to_string_lossy());
        let url = "https://docs.test/mcp";
        let current = credentials_path("my-docs", url).unwrap();
        let old = current.with_file_name("my-docs.json");
        write_private(&old, "{}").unwrap();
        assert!(logout("my-docs", url).unwrap(), "nothing said removed");
        assert!(!old.exists(), "the old sign-in stayed");
        write_private(&current, "{}").unwrap();
        assert!(logout("my-docs", url).unwrap());
        assert!(!current.exists());
        assert!(!logout("my-docs", url).unwrap());
    }

    /// A sign-in is the server's at its address, as Codex keys it: a name
    /// used again for another address doesn't send the old token there.
    #[test]
    fn a_sign_in_belongs_to_its_servers_address() {
        let at = |url| credentials_path("docs", url).unwrap();
        assert_eq!(at("https://a.test/mcp"), at("https://a.test/mcp"));
        assert_ne!(at("https://a.test/mcp"), at("https://b.test/mcp"));
    }

    #[cfg(unix)]
    #[test]
    fn tokens_are_written_for_the_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp_oauth").join("s.json");
        write_private(&path, "{}").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let dir_mode = std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
    }
}
