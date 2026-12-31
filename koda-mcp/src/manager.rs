//! Multi-server connection manager — owns all MCP clients.
//!
//! `McpManager` is the single entry point for the rest of koda-core.
//! It starts servers in the background, discovers tools, and routes tool
//! calls to the right server. Each thread has its own.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::sync::watch;

use super::client::{McpClient, McpClientStatus};
use super::config::{McpServerConfig, McpTransport};
use super::tool_bridge::{McpToolAnnotations, is_tool_of, parse_mcp_tool_name};
use koda_command::ToolEffect;
use koda_providers::ToolDefinition;

/// A thread's MCP manager, shared by its turns and the host that reports on
/// it.
pub type SharedMcpManager = Arc<tokio::sync::RwLock<McpManager>>;

/// Told when a server's startup changes, for the
/// `mcpServer/startupStatus/updated` notification.
pub type McpStatusFn = Arc<dyn Fn(McpStartupUpdate) + Send + Sync>;

/// One server's startup, as it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpStartupUpdate {
    /// The server.
    pub server: String,
    /// Where its startup stands.
    pub status: McpStartupStatus,
}

/// Where a server's startup stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpStartupStatus {
    /// Starting.
    Starting,
    /// Started; its tools are offered.
    Ready,
    /// It failed to start, for this reason.
    Failed(String),
    /// Stopped before it had started.
    Cancelled,
}

/// Manager for all MCP server connections.
///
/// Owns the set of `McpClient` instances and provides a unified interface
/// for tool discovery and execution. Servers start in the background, as
/// Codex's do ([`Self::start_server`]): a turn waits for those still
/// starting ([`Self::wait_for_startup`]), and opening a thread waits only
/// for the required ones.
pub struct McpManager {
    /// Connected (or attempted) clients, keyed by server name. A server
    /// still starting has a stand-in with no tools.
    clients: HashMap<String, McpClient>,

    /// Cached tool annotations for classify_tool lookups.
    /// Keyed by the tool's name for the model (`server__tool`).
    annotations: HashMap<String, McpToolAnnotations>,

    /// The servers' configs, to tell what a reload changes.
    configs: HashMap<String, McpServerConfig>,

    /// The thread's folder, where a stdio server without a `cwd` starts.
    folder: Option<std::path::PathBuf>,

    /// Who answers the servers' requests for input.
    elicitor: crate::elicitation::ElicitorSlot,

    /// Servers whose startup is under way, with the startup's number. A
    /// startup that finishes after a newer one began, or after its server
    /// was stopped, is discarded.
    startups: HashMap<String, u64>,

    /// The last startup's number.
    generation: u64,

    /// Bumped whenever a startup ends, for those waiting on one.
    changed: watch::Sender<u64>,

    /// Told when a server's startup changes.
    on_status: Option<McpStatusFn>,
}

impl Default for McpManager {
    fn default() -> Self {
        Self::new()
    }
}

impl McpManager {
    /// Create an empty manager (no servers configured).
    pub fn new() -> Self {
        Self {
            clients: HashMap::new(),
            annotations: HashMap::new(),
            configs: HashMap::new(),
            folder: None,
            elicitor: Default::default(),
            startups: HashMap::new(),
            generation: 0,
            changed: watch::channel(0).0,
            on_status: None,
        }
    }

    /// The thread's folder: a stdio server starts there unless its config names
    /// another, which may be relative to it. The process's own folder is that of
    /// whichever window started the background server.
    pub fn set_folder(&mut self, folder: std::path::PathBuf) {
        self.folder = Some(folder);
    }

    /// `config` with the folder it starts in.
    fn placed(&self, mut config: McpServerConfig) -> McpServerConfig {
        if let (McpTransport::Stdio { cwd, .. }, Some(folder)) =
            (&mut config.transport, &self.folder)
        {
            let place = folder.join(cwd.as_deref().unwrap_or_default());
            // `join` with nothing leaves a slash at the end.
            let place = if cwd.is_none() { folder.clone() } else { place };
            *cwd = Some(place.to_string_lossy().into_owned());
        }
        config
    }

    /// Who answers the servers' requests for input, the ones already
    /// started included.
    pub fn set_elicitor(&self, elicitor: std::sync::Arc<dyn crate::elicitation::Elicitor>) {
        self.elicitor.set(elicitor);
    }

    /// Who is told when a server's startup changes.
    pub fn set_status_fn(&mut self, on_status: McpStatusFn) {
        self.on_status = Some(on_status);
    }

    fn report(&self, server: &str, status: McpStartupStatus) {
        if let Some(on_status) = &self.on_status {
            on_status(McpStartupUpdate {
                server: server.to_string(),
                status,
            });
        }
    }

    fn purge_annotations(&mut self, name: &str) {
        self.annotations.retain(|tool, _| !is_tool_of(tool, name));
    }

    /// Start every server in `configs` in the background.
    pub async fn start_all(this: &SharedMcpManager, configs: HashMap<String, McpServerConfig>) {
        if !configs.is_empty() {
            tracing::info!(
                count = configs.len(),
                servers = ?configs.keys().collect::<Vec<_>>(),
                "starting MCP servers"
            );
        }
        for (name, config) in configs {
            Self::start_server(this, name, config).await;
        }
    }

    /// Start server `name` in the background, replacing one of that name.
    /// Until it has started it is listed as starting, with no tools.
    pub async fn start_server(this: &SharedMcpManager, name: String, config: McpServerConfig) {
        let config = this.read().await.placed(config);
        let (generation, old) = {
            let mut manager = this.write().await;
            manager.generation += 1;
            let generation = manager.generation;
            manager.startups.insert(name.clone(), generation);
            manager.configs.insert(name.clone(), config.clone());
            manager.purge_annotations(&name);
            let old = manager.clients.insert(
                name.clone(),
                McpClient::starting(name.clone(), config.clone()),
            );
            manager.report(&name, McpStartupStatus::Starting);
            (generation, old)
        };
        if let Some(mut old) = old {
            old.disconnect().await;
        }
        let elicitor = this.read().await.elicitor.clone();
        let this = Arc::clone(this);
        tokio::spawn(async move {
            let mut client = McpClient::new(name.clone(), config).with_elicitor(elicitor);
            let result = client.connect().await;
            let mut manager = this.write().await;
            if manager.startups.get(&name) != Some(&generation) {
                // Stopped or restarted meanwhile.
                drop(manager);
                client.disconnect().await;
                return;
            }
            manager.startups.remove(&name);
            for tool in client.tools() {
                manager
                    .annotations
                    .insert(tool.definition.name.clone(), tool.annotations.clone());
            }
            let status = match result {
                Ok(()) => McpStartupStatus::Ready,
                Err(e) => McpStartupStatus::Failed(without_url_secrets(&format!("{e:#}"))),
            };
            manager.clients.insert(name.clone(), client);
            manager.report(&name, status);
            manager.changed.send_modify(|n| *n += 1);
        });
    }

    /// Stop server `name` and forget it. Returns whether there was one.
    pub async fn stop_server(this: &SharedMcpManager, name: &str) -> bool {
        let client = {
            let mut manager = this.write().await;
            manager.configs.remove(name);
            let was_starting = manager.startups.remove(name).is_some();
            manager.purge_annotations(name);
            let client = manager.clients.remove(name);
            if was_starting {
                manager.report(name, McpStartupStatus::Cancelled);
                manager.changed.send_modify(|n| *n += 1);
            }
            client
        };
        match client {
            Some(mut client) => {
                client.disconnect().await;
                true
            }
            None => false,
        }
    }

    /// Bring the servers in line with `desired`, as Codex's
    /// `config/mcpServer/reload` does: stop those no longer configured,
    /// start new ones, and restart those whose config changed. Koda also
    /// restarts those that failed, so a reload is how a failed server is
    /// tried again.
    pub async fn reconcile(this: &SharedMcpManager, desired: HashMap<String, McpServerConfig>) {
        let (stop, start) = {
            let manager = this.read().await;
            let stop: Vec<String> = manager
                .configs
                .keys()
                .filter(|name| !desired.contains_key(*name))
                .cloned()
                .collect();
            let start: Vec<(String, McpServerConfig)> = desired
                .into_iter()
                .map(|(name, config)| (name, manager.placed(config)))
                .filter(|(name, config)| {
                    manager.configs.get(name) != Some(config)
                        || manager
                            .clients
                            .get(name)
                            .is_some_and(|c| c.status() == McpClientStatus::Failed)
                })
                .collect();
            (stop, start)
        };
        for name in stop {
            Self::stop_server(this, &name).await;
        }
        for (name, config) in start {
            Self::start_server(this, name, config).await;
        }
    }

    /// Wait until no server is starting, or, with `only`, none of those.
    /// Each startup is bounded by its server's `startup_timeout_sec`.
    pub async fn wait_for_startup(this: &SharedMcpManager, only: Option<&[String]>) {
        let mut changed = this.read().await.changed.subscribe();
        loop {
            {
                let manager = this.read().await;
                let waiting = manager
                    .startups
                    .keys()
                    .any(|name| only.is_none_or(|only| only.contains(name)));
                if !waiting {
                    return;
                }
            }
            if changed.changed().await.is_err() {
                return;
            }
        }
    }

    /// Wait for the required servers, then say which failed: `name: why`
    /// for each. Codex's thread start waits for these the same way.
    pub async fn required_failures(this: &SharedMcpManager) -> Vec<String> {
        let required: Vec<String> = {
            let manager = this.read().await;
            manager
                .configs
                .iter()
                .filter(|(_, config)| config.required)
                .map(|(name, _)| name.clone())
                .collect()
        };
        if required.is_empty() {
            return Vec::new();
        }
        Self::wait_for_startup(this, Some(&required)).await;
        let manager = this.read().await;
        let mut failed: Vec<String> = required
            .iter()
            .filter_map(|name| {
                let client = manager.clients.get(name)?;
                (client.status() != McpClientStatus::Connected).then(|| {
                    let why = client.last_error();
                    format!("{name}: {}", why.as_deref().unwrap_or("it didn't start"))
                })
            })
            .collect();
        failed.sort();
        failed
    }

    /// Get all discovered tool definitions across all connected servers.
    /// A server's `instructions` aren't in them: the system prompt carries
    /// those once per server (koda-core's `render_mcp_instructions_section`).
    pub fn all_tool_definitions(&self) -> Vec<ToolDefinition> {
        self.clients
            .values()
            .filter(|c| c.status() == McpClientStatus::Connected)
            .flat_map(|c| c.tools().iter().map(|t| t.definition.clone()))
            .collect()
    }

    /// The tools of connected servers that may be deferred behind tool
    /// search: every server's but those that opt out (`omit_tools_from =
    /// ["deferred"]`), as Codex defers them.
    pub fn deferrable_tool_names(&self) -> Vec<String> {
        self.clients
            .values()
            .filter(|c| c.status() == McpClientStatus::Connected && c.config().deferrable())
            .flat_map(|c| c.tools().iter().map(|t| t.definition.name.clone()))
            .collect()
    }

    /// The connected servers whose tools may be deferred, by name, sorted.
    pub fn deferrable_servers(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .clients
            .iter()
            .filter(|(_, c)| {
                c.status() == McpClientStatus::Connected
                    && c.config().deferrable()
                    && !c.tools().is_empty()
            })
            .map(|(name, _)| name.clone())
            .collect();
        names.sort();
        names
    }

    /// Server-provided instructions for every connected MCP server that
    /// returned a non-empty `instructions` field during `initialize` (#922).
    ///
    /// Returns `(server_name, instructions)` pairs sorted by server name for
    /// stable prompt rendering. Empty when no MCP server provided guidance —
    /// non-MCP users pay zero tokens for the missing block.
    pub fn server_instructions(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .clients
            .iter()
            .filter(|(_, c)| c.status() == McpClientStatus::Connected)
            .filter_map(|(name, c)| {
                c.instructions()
                    .map(|instr| (name.clone(), instr.to_string()))
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Classify an MCP tool's effect using cached annotations.
    pub fn classify_tool(&self, qualified_name: &str) -> ToolEffect {
        let annotations = self.annotations.get(qualified_name);
        super::tool_bridge::classify_mcp_tool(annotations)
    }

    /// The server that has the tool the model knows as `name`, and the tool's
    /// own name there, which the model's may differ from
    /// ([`super::tool_bridge::name_for_model`]).
    fn tool_named<'a>(&'a self, name: &'a str) -> Result<(&'a McpClient, &'a str)> {
        let found = self.clients.values().find_map(|client| {
            let tool = client.tools().iter().find(|t| t.definition.name == name)?;
            Some((client, tool.original_name.as_str()))
        });
        if let Some(found) = found {
            return Ok(found);
        }
        // One the server doesn't list: its own answer says so.
        let (server, tool) = parse_mcp_tool_name(name)
            .context("invalid MCP tool name format (expected server__tool)")?;
        let client = self
            .clients
            .get(server)
            .context(format!("MCP server '{server}' not found"))?;
        Ok((client, tool))
    }

    /// Call the tool the model knows as `qualified_name` (`server__tool`).
    pub async fn call_tool(&self, qualified_name: &str, arguments: Value) -> Result<McpToolOutput> {
        let (client, tool_name) = self.tool_named(qualified_name)?;
        if client.status() != McpClientStatus::Connected {
            anyhow::bail!(
                "MCP server '{}' is not connected{}",
                client.name(),
                match client.failure() {
                    Some(why) => format!(": {}", without_url_secrets(why)),
                    None => format!(" (status: {:?})", client.status()),
                }
            );
        }

        let result = client.call_tool(tool_name, arguments).await?;

        // Marked as data: an MCP server's text, error text included, isn't
        // the user's.
        let mut output = tool_output(&result);
        output.text = koda_providers::untrusted::wrap(qualified_name, &output.text);

        // Check for error flag.
        if result.is_error.unwrap_or(false) {
            anyhow::bail!("MCP tool error: {}", output.text);
        }

        Ok(output)
    }

    /// Check whether a qualified name belongs to a registered MCP tool.
    pub fn has_tool(&self, qualified_name: &str) -> bool {
        self.annotations.contains_key(qualified_name)
    }

    /// Get a summary of all servers and their status.
    pub fn status_summary(&self) -> Vec<McpServerStatus> {
        self.clients
            .values()
            .map(|c| McpServerStatus {
                name: c.name().to_string(),
                status: c.status(),
                tool_count: c.tools().len(),
                tools: c
                    .tools()
                    .iter()
                    .map(|t| McpToolSummary {
                        name: t.original_name.clone(),
                        description: server_description(c.name(), &t.definition.description),
                    })
                    .collect(),
                resources: c.resources().to_vec(),
                error: c.last_error(),
            })
            .collect()
    }

    /// Read resource `uri` from server `server`, as an `@server:uri`
    /// mention asks.
    pub async fn read_resource(
        &self,
        server: &str,
        uri: &str,
    ) -> Result<Vec<crate::client::ResourceContent>> {
        let client = self
            .clients
            .get(server)
            .context(format!("MCP server '{server}' not found"))?;
        if client.status() != McpClientStatus::Connected {
            anyhow::bail!("MCP server '{server}' is not connected");
        }
        client.read_resource(uri).await
    }

    /// Whether the thread has any MCP server, started or not.
    pub fn has_servers(&self) -> bool {
        !self.clients.is_empty()
    }

    /// The names of all the thread's servers, connected or not.
    pub fn server_names(&self) -> Vec<String> {
        self.clients.keys().cloned().collect()
    }

    /// The connected servers' names, sorted.
    pub fn connected_servers(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .clients
            .values()
            .filter(|c| c.status() == McpClientStatus::Connected)
            .map(|c| c.name().to_string())
            .collect();
        names.sort();
        names
    }

    /// The resources server `name` offers.
    pub fn resources_of(&self, name: &str) -> Vec<crate::client::ResourceSummary> {
        self.clients
            .get(name)
            .map(|c| c.resources().to_vec())
            .unwrap_or_default()
    }

    /// The resource templates server `name` offers.
    pub async fn resource_templates_of(
        &self,
        name: &str,
    ) -> Result<Vec<crate::client::ResourceTemplateSummary>> {
        let client = self
            .clients
            .get(name)
            .context(format!("MCP server '{name}' not found"))?;
        client.list_resource_templates().await
    }

    /// Whether `name` is one of the thread's servers, connected.
    pub fn is_connected(&self, name: &str) -> bool {
        self.clients
            .get(name)
            .is_some_and(|c| c.status() == McpClientStatus::Connected)
    }

    /// Why `name` can't be used, for the model: what is wrong with a server
    /// the thread has, or that it has none of that name.
    pub fn why_not_connected(&self, name: &str) -> String {
        let Some(client) = self.clients.get(name) else {
            let connected = self.connected_servers();
            let connected = if connected.is_empty() {
                "none".to_string()
            } else {
                connected.join(", ")
            };
            return format!("no MCP server named '{name}'. Connected: {connected}.");
        };
        match client.failure() {
            Some(why) => format!(
                "MCP server '{name}' isn't connected: {}.",
                without_url_secrets(why)
            ),
            None => format!("MCP server '{name}' isn't connected."),
        }
    }

    /// Compact status for the TUI status bar.
    ///
    /// Returns `None` if no MCP servers are configured (hide the indicator).
    pub fn status_bar_summary(&self) -> Option<McpStatusBarInfo> {
        if self.clients.is_empty() {
            return None;
        }
        let total = self.clients.len();
        let connected = self
            .clients
            .values()
            .filter(|c| c.status() == McpClientStatus::Connected)
            .count();
        let failed = self
            .clients
            .values()
            .filter(|c| c.status() == McpClientStatus::Failed)
            .count();
        Some(McpStatusBarInfo {
            connected,
            failed,
            total,
        })
    }

    /// Reconnect a specific server by name.
    ///
    /// Disconnects the existing client (if any) and reconnects using the
    /// stored config. Returns the number of tools discovered on success.
    pub async fn reconnect_server(&mut self, name: &str) -> Result<usize> {
        self.purge_annotations(name);
        let client = self
            .clients
            .get_mut(name)
            .with_context(|| format!("MCP server '{name}' not found"))?;

        // Disconnect first.
        client.disconnect().await;

        // Reconnect.
        client.connect().await?;

        // Re-cache annotations.
        for tool in client.tools() {
            self.annotations
                .insert(tool.definition.name.clone(), tool.annotations.clone());
        }

        Ok(client.tools().len())
    }

    /// Disconnect all servers, each given its time to stop, all at once.
    pub async fn shutdown(&mut self) {
        futures_util::future::join_all(self.clients.values_mut().map(McpClient::disconnect)).await;
        self.clients.clear();
        self.configs.clear();
        // A startup still under way is discarded when it ends.
        self.startups.clear();
        self.changed.send_modify(|n| *n += 1);
        self.annotations.clear();
        tracing::info!("all MCP servers disconnected");
    }

    /// Add a server at runtime (hot-reload).
    ///
    /// Connects immediately. If a server with this name already exists,
    /// it is disconnected first.
    pub async fn add_server(&mut self, name: String, config: McpServerConfig) -> Result<()> {
        // Disconnect any existing server with this name.
        if let Some(mut old) = self.clients.remove(&name) {
            old.disconnect().await;
            // Remove stale annotations.
            self.purge_annotations(&name);
        }

        self.startups.remove(&name);
        self.configs.insert(name.clone(), config.clone());
        let mut client = McpClient::new(name.clone(), config).with_elicitor(self.elicitor.clone());
        client.connect().await?;

        // Cache annotations for the new tools.
        for tool in client.tools() {
            self.annotations
                .insert(tool.definition.name.clone(), tool.annotations.clone());
        }

        self.clients.insert(name, client);
        Ok(())
    }

    /// Remove and disconnect a server by name.
    ///
    /// Returns `true` if a server was found and removed.
    pub async fn remove_server(&mut self, name: &str) -> bool {
        self.configs.remove(name);
        self.startups.remove(name);
        if let Some(mut client) = self.clients.remove(name) {
            client.disconnect().await;
            self.purge_annotations(name);
            tracing::info!(server = %name, "MCP server removed");
            true
        } else {
            false
        }
    }

    /// Is the manager empty (no servers configured)?
    pub fn is_empty(&self) -> bool {
        self.clients.is_empty()
    }

    /// Number of connected servers.
    pub fn connected_count(&self) -> usize {
        self.clients
            .values()
            .filter(|c| c.status() == McpClientStatus::Connected)
            .count()
    }

    // ── Test helpers ─────────────────────────────────────────────────────

    /// Insert a pre-built client directly (test-only).
    #[cfg(test)]
    pub(crate) fn insert_client_for_test(&mut self, client: McpClient) {
        let name = client.name().to_string();
        for tool in client.tools() {
            self.annotations
                .insert(tool.definition.name.clone(), tool.annotations.clone());
        }
        self.clients.insert(name, client);
    }
}

/// Status summary for a single MCP server.
#[derive(Debug, Clone)]
pub struct McpServerStatus {
    /// Server name.
    pub name: String,
    /// Connection status.
    pub status: McpClientStatus,
    /// Number of discovered tools.
    pub tool_count: usize,
    /// The tools, by their names on the server.
    pub tools: Vec<McpToolSummary>,
    /// The resources it offers.
    pub resources: Vec<crate::client::ResourceSummary>,
    /// Last error message (if failed).
    pub error: Option<String>,
}

/// One of a server's tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpToolSummary {
    /// Its name on the server.
    pub name: String,
    /// What it does, as the server says.
    pub description: Option<String>,
}

/// Compact MCP status for the TUI status bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpStatusBarInfo {
    /// Number of connected servers.
    pub connected: usize,
    /// Number of failed servers.
    pub failed: usize,
    /// Total configured servers.
    pub total: usize,
}

/// `e` with no address's query or sign-in in it: an error goes to the
/// transcript and the client, and an address may carry a key.
pub(crate) fn scrubbed(e: anyhow::Error) -> anyhow::Error {
    anyhow::anyhow!(without_url_secrets(&format!("{e:#}")))
}

/// `text` with each URL's user, query and fragment left out: a server's
/// address can hold a key (`?apiKey=…`), and a failure quotes the address.
/// Codex keeps it out of its startup warnings too.
pub(crate) fn without_url_secrets(text: &str) -> String {
    scrub_urls(text, |_| true)
}

/// As [`without_url_secrets`], for the URLs at `address`'s host alone: an
/// error of the server's own may quote others the model needs whole.
pub(crate) fn without_secrets_of(address: &str, text: &str) -> String {
    let own = host_of(address);
    // As the HTTP client writes it: an international name in ASCII, an IPv6
    // address in its short form.
    let written = reqwest::Url::parse(address).map(|url| host_of(url.as_str()));
    scrub_urls(text, |host| {
        host == own || written.as_ref().is_ok_and(|written| host == written)
    })
}

/// Where the next URL in `text` starts. A scheme is written in any case.
fn next_url(text: &str) -> Option<usize> {
    text.match_indices("://").find_map(|(at, _)| {
        let (before, _) = text.split_at(at);
        let before = before.as_bytes();
        let ends_in = |scheme: &[u8]| {
            before
                .last_chunk::<5>()
                .is_some_and(|end| end.eq_ignore_ascii_case(scheme))
        };
        let http = before
            .last_chunk::<4>()
            .is_some_and(|end| end.eq_ignore_ascii_case(b"http"));
        if ends_in(b"https") {
            Some(at - 5)
        } else {
            http.then(|| at - 4)
        }
    })
}

/// `url`, one address and nothing else, without its user, query and fragment,
/// whatever characters they hold.
pub(crate) fn address_only(url: &str) -> String {
    let (address, _) = url.split_at(url.find(['?', '#']).unwrap_or(url.len()));
    let (scheme, host, path) = parts(address);
    format!("{scheme}://{host}{path}")
}

/// `url`'s scheme, its host with any port and without a sign-in, and what
/// follows it.
fn parts(url: &str) -> (&str, &str, &str) {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let (authority, after) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    (
        scheme,
        authority.rsplit('@').next().unwrap_or_default(),
        after,
    )
}

/// `url`'s host and port to compare by: in lower case, the scheme's own port
/// left out, as the HTTP client writes it.
fn host_of(url: &str) -> String {
    let (scheme, host, _) = parts(url);
    let port = if scheme.eq_ignore_ascii_case("https") {
        ":443"
    } else {
        ":80"
    };
    let host = host.to_ascii_lowercase();
    host.strip_suffix(port).unwrap_or(&host).to_string()
}

fn scrub_urls(text: &str, scrub: impl Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = next_url(rest) {
        let (before, url) = rest.split_at(start);
        out.push_str(before);
        // Up to the next URL, blank, quote, backtick or angle bracket; with a
        // query, to the next blank or quote: it may hold a `,`, a `)` or a
        // URL, and is left out whole. The query of an address being cut runs
        // on past a backtick or angle bracket too, to the next blank or
        // double quote, so a key with one in it goes whole; another's stops
        // there, and at an address to cut, which may follow it with nothing
        // between or be part of it.
        let (_, past_scheme) = url.split_at(url.find("://").map_or(0, |at| at + 3));
        let scheme = url.len() - past_scheme.len();
        let next = next_url(past_scheme).map_or(url.len(), |next| scheme + next);
        let (alone, _) = url.split_at(next);
        let closes = |c: char| c.is_whitespace() || matches!(c, '"' | '`' | '<' | '>');
        let stop = alone
            .char_indices()
            .find(|&(_, c)| closes(c) || matches!(c, '?' | '#'));
        let (address, _) = alone.split_at(stop.map_or(alone.len(), |(at, _)| at));
        let cut = scrub(&host_of(address));
        let end = match stop {
            Some((query, '?' | '#')) => {
                let (_, from_query) = url.split_at(query);
                let ends = |c: char| c.is_whitespace() || c == '"';
                let ends_query = |c: char| if cut { ends(c) } else { closes(c) };
                let end = query + from_query.find(ends_query).unwrap_or(from_query.len());
                if cut {
                    end
                } else {
                    address_to_cut(url, query, end, &scrub).unwrap_or(end)
                }
            }
            Some((closed, _)) => closed,
            None => next,
        };
        let (url, after) = url.split_at(end);
        rest = after;
        if !scrub(&host_of(url)) {
            out.push_str(url);
            continue;
        }
        let (scheme, host, path) = parts(url);
        out.push_str(&format!("{scheme}://{host}"));
        let Some(query) = path.find(['?', '#']) else {
            out.push_str(path);
            continue;
        };
        let (path, query) = path.split_at(query);
        out.push_str(path);
        // The sentence's own punctuation after the URL, and the backtick or
        // angle bracket it was written in.
        let kept = query
            .trim_end_matches([')', '\'', ',', '.', ':', ';', '`', '>'])
            .len();
        let (_, punctuation) = query.split_at(kept);
        out.push_str(punctuation);
    }
    out.push_str(rest);
    out
}

/// Where in `text[from..to]`, an address's query, an address that `scrub`
/// picks starts.
fn address_to_cut(
    text: &str,
    from: usize,
    to: usize,
    scrub: &impl Fn(&str) -> bool,
) -> Option<usize> {
    let mut at = from;
    loop {
        let rest = text.get(at..to)?;
        let start = next_url(rest)?;
        let (_, url) = rest.split_at(start);
        // Written with nothing after its host, it may be closed by what is
        // around it; those characters can be in a sign-in too.
        let closes = |c: char| matches!(c, ',' | ')' | '\'' | '&' | ';');
        let (closed, _) = url.split_at(url.find(closes).unwrap_or(url.len()));
        if scrub(&host_of(url)) || scrub(&host_of(closed)) {
            return Some(at + start);
        }
        at += start + url.find("://")? + 3;
    }
}

/// A tool's description as its server gave it: without the `[MCP:<server>]`
/// mark Koda adds for the model, and `None` when the server gave none.
fn server_description(server: &str, description: &str) -> Option<String> {
    let description = description
        .strip_prefix(&format!("[MCP:{server}] "))
        .unwrap_or(description);
    (description != "MCP tool (no description)" && !description.is_empty())
        .then(|| description.to_string())
}

/// What a tool answered, for the model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpToolOutput {
    /// The text, with a line for what isn't text.
    pub text: String,
    /// The images, each its MIME type and base64.
    pub images: Vec<(String, String)>,
}

/// `result`'s content for the model: text as it is, images as images, and an
/// address and type for what it can't be given.
fn tool_output(result: &rmcp::model::CallToolResult) -> McpToolOutput {
    use rmcp::model::{ContentBlock, ResourceContents};
    let mut parts: Vec<String> = Vec::new();
    let mut images: Vec<(String, String)> = Vec::new();
    let typed = |mime: Option<&str>| mime.unwrap_or("unknown type").to_string();

    for content in &result.content {
        match content {
            ContentBlock::Text(text) => parts.push(text.text.clone()),
            ContentBlock::Image(image) => {
                images.push((image.mime_type.clone(), image.data.clone()));
            }
            ContentBlock::Audio(audio) => {
                parts.push(format!("[audio, {}, left out]", audio.mime_type));
            }
            ContentBlock::Resource(embedded) => match &embedded.resource {
                ResourceContents::TextResourceContents { uri, text, .. } => {
                    parts.push(format!("[resource {uri}]\n{text}"));
                }
                ResourceContents::BlobResourceContents {
                    uri,
                    mime_type,
                    blob,
                    ..
                } => match mime_type.as_deref() {
                    Some(mime) if mime.starts_with("image/") => {
                        parts.push(format!("[resource {uri}, an image]"));
                        images.push((mime.to_string(), blob.clone()));
                    }
                    mime => parts.push(format!(
                        "[resource {uri}, {}, {} bytes of base64, left out]",
                        typed(mime),
                        blob.len()
                    )),
                },
                // A kind newer than Koda knows.
                _ => parts.push("[a resource of an unknown kind, left out]".to_string()),
            },
            ContentBlock::ResourceLink(link) => parts.push(format!(
                "[link to resource {}: {}, {}]",
                link.name,
                link.uri,
                typed(link.mime_type.as_deref())
            )),
            _ => parts.push("[content of an unknown kind, left out]".to_string()),
        }
    }

    // Servers that answer with structure should repeat it as text; not all do.
    if parts.is_empty()
        && images.is_empty()
        && let Some(structured) = &result.structured_content
    {
        parts.push(structured.to_string());
    }
    let text = match (parts.is_empty(), images.len()) {
        (true, 0) => "(no output)".to_string(),
        (true, count) => format!("{count} image(s)."),
        _ => parts.join("\n"),
    };
    McpToolOutput { text, images }
}

// ── Tests ───────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::super::config::{McpServerConfig, McpTransport};
    use super::*;
    use std::collections::HashMap;

    /// Build a dummy stdio config (won't actually connect).
    fn dummy_config() -> McpServerConfig {
        McpServerConfig {
            transport: McpTransport::Stdio {
                command: "false".into(),
                args: vec![],
                env: HashMap::new(),
                env_vars: Vec::new(),
                cwd: None,
            },
            startup_timeout_sec: 1,
            tool_timeout_sec: 1,
            enabled_tools: None,
            disabled_tools: None,
            required: false,
            tool_input_schema_max_bytes: None,
            omit_tools_from: None,
            scopes: None,
        }
    }

    /// Where `cwd` puts a server of a thread in `/work/app`.
    fn placed_at(cwd: Option<&str>) -> String {
        let mut manager = McpManager::new();
        manager.set_folder("/work/app".into());
        let mut config = dummy_config();
        if let McpTransport::Stdio { cwd: place, .. } = &mut config.transport {
            *place = cwd.map(str::to_string);
        }
        match manager.placed(config).transport {
            McpTransport::Stdio { cwd, .. } => cwd.unwrap(),
            _ => unreachable!(),
        }
    }

    #[test]
    fn a_stdio_server_starts_in_the_threads_folder() {
        assert_eq!(placed_at(None), "/work/app");
        assert_eq!(placed_at(Some("tools")), "/work/app/tools");
        assert_eq!(placed_at(Some("/opt/server")), "/opt/server");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_started_server_runs_in_the_threads_folder() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().canonicalize().unwrap();
        let mut manager = McpManager::new();
        manager.set_folder(folder.clone());
        let manager = std::sync::Arc::new(tokio::sync::RwLock::new(manager));
        let mut config = dummy_config();
        if let McpTransport::Stdio { command, args, .. } = &mut config.transport {
            *command = "sh".into();
            *args = vec!["-c".into(), "pwd > where.txt".into()];
        }
        McpManager::start_server(&manager, "here".into(), config).await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let seen = loop {
            let seen = std::fs::read_to_string(folder.join("where.txt")).unwrap_or_default();
            if !seen.is_empty() {
                break seen;
            }
            assert!(std::time::Instant::now() < deadline, "never ran there");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        assert_eq!(std::path::Path::new(seen.trim()), folder);
    }

    /// Build a manager with one disconnected and one failed client.
    fn manager_with_mixed_clients() -> McpManager {
        let mut mgr = McpManager::new();

        let c1 = McpClient::new("server_a".into(), dummy_config());
        // c1 stays Disconnected (default)
        mgr.insert_client_for_test(c1);

        let mut c2 = McpClient::new("server_b".into(), dummy_config());
        c2.set_status_for_test(McpClientStatus::Failed);
        c2.set_last_error_for_test(Some("connection refused".into()));
        mgr.insert_client_for_test(c2);

        mgr
    }

    // ── call_tool on disconnected server ───────────────────────────────

    #[test]
    fn a_failure_keeps_a_url_s_secrets_out() {
        for (text, clean) in [
            (
                "error sending request for url (https://x.example/mcp?apiKey=SECRET): refused",
                "error sending request for url (https://x.example/mcp): refused",
            ),
            (
                "http://me:SECRET@x.example:9/mcp#SECRET and https://y.example?k=SECRET",
                "http://x.example:9/mcp and https://y.example",
            ),
            ("no address here", "no address here"),
            (
                "for url (http://x.example/mcp?features=docs,tools&apiKey=SECRET)",
                "for url (http://x.example/mcp)",
            ),
            (
                "'HTTP://x.example/a,b?filter=n('x')&apiKey=SECRET' is refused",
                "'HTTP://x.example/a,b' is refused",
            ),
            (
                "http://x.example,http://me:SECRET@y.example/mcp",
                "http://x.example,http://y.example/mcp",
            ),
            (
                "see https://x.example/a, or ask",
                "see https://x.example/a, or ask",
            ),
            ("http://", "http://"),
            // A backtick or angle bracket in the query doesn't end it; one
            // the address was written in stays.
            (
                "for url (https://x.example/mcp?k=SEC`RET&x=SECRET): refused",
                "for url (https://x.example/mcp): refused",
            ),
            (
                "https://x.example/mcp?k=SEC<RET>SECRET was refused",
                "https://x.example/mcp was refused",
            ),
            (
                "see `https://x.example/mcp?k=SECRET` or <https://y.example?k=SECRET>",
                "see `https://x.example/mcp` or <https://y.example>",
            ),
        ] {
            assert_eq!(without_url_secrets(text), clean, "{text}");
        }
    }

    #[test]
    fn an_address_alone_loses_its_whole_query() {
        for (url, clean) in [
            (
                "http://x.example/mcp?name=my app`&k=SECRET",
                "http://x.example/mcp",
            ),
            ("https://me:SECRET@x.example#SECRET", "https://x.example"),
        ] {
            assert_eq!(address_only(url), clean);
        }
    }

    /// A failed call's text loses the key in the server's own address, however
    /// the client writes it, and keeps the other addresses whole.
    #[test]
    fn only_the_servers_own_address_is_cut() {
        let cut = |text: &str| without_secrets_of("https://X.example:443/mcp?apiKey=SECRET", text);
        assert_eq!(
            cut("for url (https://x.example/mcp?apiKey=SECRET)"),
            "for url (https://x.example/mcp)"
        );
        let written = "for url (https://xn--bcher-kva.example/mcp?k=SECRET)";
        assert_eq!(
            without_secrets_of("https://b\u{fc}cher.example/mcp?k=SECRET", written),
            "for url (https://xn--bcher-kva.example/mcp)"
        );
        let other = "404 for https://api.example/search?q=rust&page=2; see https://y.example/#a";
        assert_eq!(cut(other), other);
        // Another's query ends at the server's own address, whatever is
        // between the two.
        for between in [",", ")", "'", "&next=", "](", ""] {
            assert_eq!(
                cut(&format!(
                    "https://other.example/x?a=1{between}https://x.example/mcp?apiKey=SECRET"
                )),
                format!("https://other.example/x?a=1{between}https://x.example/mcp")
            );
        }
        assert_eq!(
            cut("https://other.example/x?a=1&next=https://me:p,w@x.example/mcp?k=SECRET"),
            "https://other.example/x?a=1&next=https://x.example/mcp"
        );
        // Another address closed by a backtick or angle bracket ends there,
        // with a query or without: the server's own after it is still cut.
        for (text, clean) in [
            (
                "<https://other.example/x>https://x.example/mcp?apiKey=SECRET",
                "<https://other.example/x>https://x.example/mcp",
            ),
            (
                "`https://other.example/x`https://x.example/mcp?apiKey=SECRET",
                "`https://other.example/x`https://x.example/mcp",
            ),
            (
                "`https://other.example/x?a=1`https://x.example/mcp?apiKey=SECRET",
                "`https://other.example/x?a=1`https://x.example/mcp",
            ),
            (
                "<https://other.example/x?a=1><https://x.example/mcp?apiKey=SECRET>",
                "<https://other.example/x?a=1><https://x.example/mcp>",
            ),
            (
                "https://other.example/?q=1<br>https://x.example/mcp?apiKey=SECRET",
                "https://other.example/?q=1<br>https://x.example/mcp",
            ),
            (
                "<https://other.example/x#frag>https://x.example/mcp?apiKey=SECRET",
                "<https://other.example/x#frag>https://x.example/mcp",
            ),
            // The server's own query, with a backtick in its key.
            (
                "for url (https://x.example/mcp?apiKey=SEC`RET): refused",
                "for url (https://x.example/mcp): refused",
            ),
        ] {
            assert_eq!(cut(text), clean, "{text}");
        }
    }

    /// The model is told what is wrong with a server, not only that it isn't
    /// connected.
    #[test]
    fn why_a_server_is_not_connected() {
        let mut manager = McpManager::new();
        assert_eq!(
            manager.why_not_connected("hf"),
            "no MCP server named 'hf'. Connected: none."
        );
        let mut client = McpClient::new("hf".into(), dummy_config());
        client.set_status_for_test(McpClientStatus::Failed);
        client.set_last_error_for_test(Some(
            "hf refused the connection; it needs a sign-in: run `koda mcp login hf`".into(),
        ));
        manager.insert_client_for_test(client);
        assert_eq!(
            manager.why_not_connected("hf"),
            "MCP server 'hf' isn't connected: hf refused the connection; it needs a sign-in: \
             run `koda mcp login hf`."
        );
    }

    /// `/mcp`, the model and a required server's error say why a command
    /// didn't start, not only that it didn't.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failure_is_told_with_its_cause() {
        let folder = tempfile::tempdir().unwrap();
        let missing = folder.path().join("no-such-server");
        let mut manager = McpManager::new();
        manager.set_folder(folder.path().to_path_buf());
        let manager = std::sync::Arc::new(tokio::sync::RwLock::new(manager));
        let mut config = dummy_config();
        config.required = true;
        if let McpTransport::Stdio { command, .. } = &mut config.transport {
            *command = missing.to_str().unwrap().into();
        }
        McpManager::start_server(&manager, "gone".into(), config).await;
        let failures = McpManager::required_failures(&manager).await;

        let cause = std::fs::File::open(&missing).unwrap_err().to_string();
        let why = format!("failed to spawn MCP server process: {cause}");
        assert_eq!(failures, [format!("gone: {why}")]);
        let manager = manager.read().await;
        assert_eq!(manager.status_summary()[0].error, Some(why.clone()));
        assert_eq!(
            manager.why_not_connected("gone"),
            format!("MCP server 'gone' isn't connected: {why}.")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn call_tool_on_disconnected_server_returns_err() {
        let mgr = manager_with_mixed_clients();
        let result = mgr
            .call_tool("server_a__some_tool", serde_json::json!({}))
            .await;
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("not connected"),
            "expected 'not connected' in: {msg}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn call_tool_on_nonexistent_server_returns_err() {
        let mgr = McpManager::new();
        let result = mgr.call_tool("ghost__tool", serde_json::json!({})).await;
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("not found"), "expected 'not found' in: {msg}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn call_tool_with_invalid_name_returns_err() {
        let mgr = McpManager::new();
        let result = mgr.call_tool("no_separator", serde_json::json!({})).await;
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("invalid MCP tool name"),
            "expected parse error in: {msg}"
        );
    }

    // ── remove_server purges annotation cache ─────────────────────────

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remove_server_purges_annotations() {
        let mut mgr = McpManager::new();
        let c = McpClient::new("myserver".into(), dummy_config());
        mgr.insert_client_for_test(c);

        // Manually insert an annotation as if the server had tools.
        mgr.annotations
            .insert("myserver__list_files".into(), McpToolAnnotations::default());
        assert!(mgr.has_tool("myserver__list_files"));

        let removed = mgr.remove_server("myserver").await;
        assert!(removed);
        assert!(
            !mgr.has_tool("myserver__list_files"),
            "annotation cache must be purged after remove"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remove_nonexistent_server_returns_false() {
        let mut mgr = McpManager::new();
        assert!(!mgr.remove_server("ghost").await);
    }

    // ── add_server: name collision ──────────────────────────────────

    /// When `add_server` is called with a name that already exists the old
    /// client and its annotations are purged BEFORE the new connect attempt.
    /// Even if the new connect fails (dummy `false` command), the stale
    /// annotations from the previous server must be gone.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn add_server_collision_purges_old_annotations() {
        let mut mgr = McpManager::new();

        // Seed an existing client with a fake annotation.
        let c = McpClient::new("myserver".into(), dummy_config());
        mgr.insert_client_for_test(c);
        mgr.annotations
            .insert("myserver__old_tool".into(), McpToolAnnotations::default());
        assert!(mgr.has_tool("myserver__old_tool"), "precondition");

        // add_server with the same name — connect will fail (command `false`).
        let result = mgr.add_server("myserver".into(), dummy_config()).await;
        // We don’t care whether connect succeeded; the annotation purge
        // must have happened regardless.
        let _ = result;

        assert!(
            !mgr.has_tool("myserver__old_tool"),
            "stale annotation must be purged on collision, even if reconnect fails"
        );
    }

    // ── reconnect_server: stale annotations ─────────────────────────

    /// `reconnect_server` must purge annotations for the given server
    /// before attempting the reconnect.  Even if the reconnect fails
    /// (dummy `false` command), stale entries must be gone.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reconnect_server_purges_stale_annotations() {
        let mut mgr = McpManager::new();

        let c = McpClient::new("db".into(), dummy_config());
        mgr.insert_client_for_test(c);
        mgr.annotations
            .insert("db__query".into(), McpToolAnnotations::default());
        mgr.annotations
            .insert("db__insert".into(), McpToolAnnotations::default());
        assert!(mgr.has_tool("db__query"), "precondition");

        // Reconnect — connect will fail (command `false`), but annotations
        // must be purged before the attempt.
        let _ = mgr.reconnect_server("db").await;

        assert!(
            !mgr.has_tool("db__query"),
            "db__query annotation must be purged after reconnect attempt"
        );
        assert!(
            !mgr.has_tool("db__insert"),
            "db__insert annotation must be purged after reconnect attempt"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reconnect_server_nonexistent_returns_err() {
        let mut mgr = McpManager::new();
        let result = mgr.reconnect_server("ghost").await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("not found"));
    }

    // ── status_bar_summary states ─────────────────────────────────────

    #[test]
    fn status_bar_summary_empty_returns_none() {
        let mgr = McpManager::new();
        assert!(mgr.status_bar_summary().is_none());
    }

    #[test]
    fn status_bar_summary_all_connected() {
        let mut mgr = McpManager::new();
        let mut c1 = McpClient::new("a".into(), dummy_config());
        c1.set_status_for_test(McpClientStatus::Connected);
        mgr.insert_client_for_test(c1);

        let mut c2 = McpClient::new("b".into(), dummy_config());
        c2.set_status_for_test(McpClientStatus::Connected);
        mgr.insert_client_for_test(c2);

        let info = mgr.status_bar_summary().unwrap();
        assert_eq!(info.connected, 2);
        assert_eq!(info.failed, 0);
        assert_eq!(info.total, 2);
    }

    #[test]
    fn status_bar_summary_partial_failure() {
        let mgr = manager_with_mixed_clients();
        let info = mgr.status_bar_summary().unwrap();
        assert_eq!(info.connected, 0);
        assert_eq!(info.failed, 1);
        assert_eq!(info.total, 2);
    }

    #[test]
    fn status_bar_summary_all_failed() {
        let mut mgr = McpManager::new();
        let mut c = McpClient::new("bad".into(), dummy_config());
        c.set_status_for_test(McpClientStatus::Failed);
        mgr.insert_client_for_test(c);

        let info = mgr.status_bar_summary().unwrap();
        assert_eq!(info.connected, 0);
        assert_eq!(info.failed, 1);
        assert_eq!(info.total, 1);
    }

    // ── tool_output ───────────────────────────────────────────────────

    /// What a tool answers with `content`, as the model gets it.
    fn answered(result: serde_json::Value) -> McpToolOutput {
        tool_output(&serde_json::from_value(result).unwrap())
    }

    #[test]
    fn a_tools_text_reaches_the_model_as_it_is() {
        let text = |text: &str| serde_json::json!({"type": "text", "text": text});
        let two = answered(serde_json::json!({"content": [text("hello"), text("world")]}));
        assert_eq!(two.text, "hello\nworld");
        assert_eq!(
            answered(serde_json::json!({"content": []})).text,
            "(no output)"
        );
    }

    #[test]
    fn what_isnt_text_reaches_the_model_too() {
        let out = answered(serde_json::json!({"content": [
            {"type": "text", "text": "Here it is."},
            {"type": "resource", "resource": {"uri": "file:///a.md", "text": "# A"}},
            {"type": "resource", "resource":
                {"uri": "file:///b.png", "mimeType": "image/png", "blob": "QkI="}},
            {"type": "resource", "resource":
                {"uri": "file:///c.zip", "mimeType": "application/zip", "blob": "Q0M="}},
            {"type": "resource_link", "uri": "file:///d.pdf", "name": "d",
                "mimeType": "application/pdf"},
            {"type": "audio", "mimeType": "audio/wav", "data": "RUU="},
            {"type": "image", "mimeType": "image/png", "data": "QUE="},
        ]}));
        assert_eq!(
            out.text,
            "Here it is.\n\
             [resource file:///a.md]\n# A\n\
             [resource file:///b.png, an image]\n\
             [resource file:///c.zip, application/zip, 4 bytes of base64, left out]\n\
             [link to resource d: file:///d.pdf, application/pdf]\n\
             [audio, audio/wav, left out]"
        );
        let png = |data: &str| ("image/png".to_string(), data.to_string());
        assert_eq!(out.images, [png("QkI="), png("QUE=")]);

        let alone = answered(serde_json::json!({"content": [
            {"type": "image", "mimeType": "image/png", "data": "QUE="}
        ]}));
        assert_eq!(alone.text, "1 image(s).");
    }

    #[test]
    fn a_structured_answer_stands_in_for_missing_text() {
        let structured = serde_json::json!({"count": 3});
        let alone = answered(serde_json::json!({
            "content": [], "structuredContent": structured
        }));
        assert_eq!(alone.text, r#"{"count":3}"#);
        let with_text = answered(serde_json::json!({
            "content": [{"type": "text", "text": "three"}], "structuredContent": structured
        }));
        assert_eq!(with_text.text, "three");
    }

    // ── Lifecycle & state-projection coverage (#896) ─────────────────────────
    //
    // Earlier tests cover the *purge* side of remove/reconnect/add. These
    // cover the projection methods (status_summary, all_tool_definitions,
    // classify_tool, is_empty, connected_count) and the multi-server
    // isolation guarantees that prevent cross-server bleed.

    use super::super::client::DiscoveredTool;

    /// Build a discovered tool with the given qualified name and read-only hint.
    fn fake_tool(qualified_name: &str, read_only: Option<bool>) -> DiscoveredTool {
        let original = qualified_name.split("__").nth(1).unwrap_or(qualified_name);
        DiscoveredTool {
            definition: ToolDefinition {
                name: qualified_name.into(),
                description: "fake test tool".into(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {}
                }),
            },
            annotations: McpToolAnnotations {
                read_only_hint: read_only,
                destructive_hint: None,
                open_world_hint: None,
            },
            original_name: original.into(),
        }
    }

    /// Build a connected client with the given seeded tools.
    fn connected_client_with_tools(name: &str, tools: Vec<DiscoveredTool>) -> McpClient {
        let mut c = McpClient::new(name.into(), dummy_config());
        c.set_status_for_test(McpClientStatus::Connected);
        c.set_tools_for_test(tools);
        c
    }

    // ── shutdown ────────────────────────────────────────────────────────

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_clears_all_annotations() {
        let mut mgr = McpManager::new();
        // Two clients, each contributing tools/annotations.
        let c1 = connected_client_with_tools("alpha", vec![fake_tool("alpha__read", Some(true))]);
        let c2 = connected_client_with_tools("beta", vec![fake_tool("beta__write", Some(false))]);
        mgr.insert_client_for_test(c1);
        mgr.insert_client_for_test(c2);

        assert!(mgr.has_tool("alpha__read"));
        assert!(mgr.has_tool("beta__write"));

        mgr.shutdown().await;

        assert!(
            !mgr.has_tool("alpha__read") && !mgr.has_tool("beta__write"),
            "shutdown must purge ALL cached annotations"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_on_empty_manager_is_noop() {
        let mut mgr = McpManager::new();
        // Should not panic; should leave manager empty.
        mgr.shutdown().await;
        assert!(mgr.is_empty());
    }

    // ── status_summary ─────────────────────────────────────────────────

    #[test]
    fn status_summary_reports_per_server_details() {
        let mut mgr = McpManager::new();

        let c1 = connected_client_with_tools(
            "good",
            vec![fake_tool("good__t1", None), fake_tool("good__t2", None)],
        );
        mgr.insert_client_for_test(c1);

        let mut c2 = McpClient::new("bad".into(), dummy_config());
        c2.set_status_for_test(McpClientStatus::Failed);
        c2.set_last_error_for_test(Some("connect timeout".into()));
        mgr.insert_client_for_test(c2);

        let mut summary = mgr.status_summary();
        // Order is HashMap-iteration-defined — normalize for assertion.
        summary.sort_by(|a, b| a.name.cmp(&b.name));

        assert_eq!(summary.len(), 2);

        assert_eq!(summary[0].name, "bad");
        assert_eq!(summary[0].status, McpClientStatus::Failed);
        assert_eq!(summary[0].tool_count, 0);
        assert_eq!(summary[0].error.as_deref(), Some("connect timeout"));

        assert_eq!(summary[1].name, "good");
        assert_eq!(summary[1].status, McpClientStatus::Connected);
        assert_eq!(summary[1].tool_count, 2);
        assert_eq!(summary[1].error, None);
    }

    #[test]
    fn status_summary_empty_returns_empty_vec() {
        let mgr = McpManager::new();
        assert!(mgr.status_summary().is_empty());
    }

    // ── all_tool_definitions ────────────────────────────────────────────

    #[test]
    fn all_tool_definitions_excludes_disconnected_and_failed_clients() {
        let mut mgr = McpManager::new();

        // Connected with 2 tools.
        let connected = connected_client_with_tools(
            "live",
            vec![fake_tool("live__a", None), fake_tool("live__b", None)],
        );
        mgr.insert_client_for_test(connected);

        // Disconnected (default) — even with tools seeded, must be excluded.
        let mut zombie = McpClient::new("zombie".into(), dummy_config());
        zombie.set_tools_for_test(vec![fake_tool("zombie__ghost", None)]);
        mgr.insert_client_for_test(zombie);

        // Failed.
        let mut failed = McpClient::new("broken".into(), dummy_config());
        failed.set_status_for_test(McpClientStatus::Failed);
        failed.set_tools_for_test(vec![fake_tool("broken__nope", None)]);
        mgr.insert_client_for_test(failed);

        let defs = mgr.all_tool_definitions();
        let names: std::collections::HashSet<&str> = defs.iter().map(|d| d.name.as_str()).collect();

        assert_eq!(
            defs.len(),
            2,
            "only the Connected client's tools may be exposed; got {names:?}"
        );
        assert!(names.contains("live__a") && names.contains("live__b"));
        assert!(!names.contains("zombie__ghost"));
        assert!(!names.contains("broken__nope"));
    }

    // ── classify_tool ──────────────────────────────────────────────────

    #[test]
    fn classify_tool_uses_cached_annotations_when_present() {
        let mut mgr = McpManager::new();
        let c = connected_client_with_tools("db", vec![fake_tool("db__select", Some(true))]);
        mgr.insert_client_for_test(c);

        // Annotation must be cached at insert time.
        assert!(mgr.has_tool("db__select"));

        // Whatever the classifier returns, it must be the SAME as the pure
        // tool_bridge classifier would return for the same annotations —
        // proving the cache is in fact looked up rather than ignored.
        let expected = super::super::tool_bridge::classify_mcp_tool(Some(&McpToolAnnotations {
            read_only_hint: Some(true),
            destructive_hint: None,
            open_world_hint: None,
        }));
        assert_eq!(mgr.classify_tool("db__select"), expected);
    }

    #[test]
    fn classify_tool_unknown_falls_back_to_default() {
        let mgr = McpManager::new();
        let unknown = mgr.classify_tool("does_not__exist");
        let expected = super::super::tool_bridge::classify_mcp_tool(None);
        assert_eq!(
            unknown, expected,
            "unknown tool must use the same default classification as a `None` annotation"
        );
    }

    // ── is_empty / connected_count ─────────────────────────────────────

    #[test]
    fn is_empty_and_connected_count_reflect_state() {
        let mut mgr = McpManager::new();
        assert!(mgr.is_empty());
        assert_eq!(mgr.connected_count(), 0);

        // Add a Disconnected client — not empty, but zero connected.
        let zombie = McpClient::new("zombie".into(), dummy_config());
        mgr.insert_client_for_test(zombie);
        assert!(!mgr.is_empty());
        assert_eq!(mgr.connected_count(), 0);

        // Add a Connected client — connected_count rises to 1.
        let live = connected_client_with_tools("live", vec![]);
        mgr.insert_client_for_test(live);
        assert_eq!(mgr.connected_count(), 1);

        // Add another Connected.
        let live2 = connected_client_with_tools("live2", vec![]);
        mgr.insert_client_for_test(live2);
        assert_eq!(mgr.connected_count(), 2);
    }

    // ── Multi-server isolation ─────────────────────────────────────────

    /// Removing one server must not touch any *other* server's annotations.
    /// Regression guard against a buggy `retain` predicate that over-purges
    /// (e.g., `starts_with(name)` instead of `parse_mcp_tool_name() == name`).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remove_server_does_not_touch_other_servers_annotations() {
        let mut mgr = McpManager::new();

        // Two servers whose names share a prefix — catches the
        // `starts_with` foot-gun: 'db' vs 'db_archive'.
        let s1 = connected_client_with_tools("db", vec![fake_tool("db__select", None)]);
        let s2 =
            connected_client_with_tools("db_archive", vec![fake_tool("db_archive__list", None)]);
        mgr.insert_client_for_test(s1);
        mgr.insert_client_for_test(s2);

        assert!(mgr.has_tool("db__select"));
        assert!(mgr.has_tool("db_archive__list"));

        let removed = mgr.remove_server("db").await;
        assert!(removed);

        assert!(
            !mgr.has_tool("db__select"),
            "removed server's tool must be gone"
        );
        assert!(
            mgr.has_tool("db_archive__list"),
            "sibling server's tool MUST survive removal of a name-prefix-sharing server"
        );
    }

    /// Same prefix-isolation guard, but for `add_server` collisions.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn add_server_collision_does_not_touch_prefix_neighbour() {
        let mut mgr = McpManager::new();

        let s1 = connected_client_with_tools("db", vec![fake_tool("db__old", None)]);
        let s2 =
            connected_client_with_tools("db_archive", vec![fake_tool("db_archive__keep", None)]);
        mgr.insert_client_for_test(s1);
        mgr.insert_client_for_test(s2);

        // add_server("db", ...) — connect will fail (dummy `false`), but
        // the purge of "db" annotations must run, while "db_archive" stays.
        let _ = mgr.add_server("db".into(), dummy_config()).await;

        assert!(!mgr.has_tool("db__old"));
        assert!(
            mgr.has_tool("db_archive__keep"),
            "add_server collision must not purge sibling-prefix server's tools"
        );
    }

    // ── server_instructions() (#922) ────────────────────────────────────

    #[test]
    fn server_instructions_empty_when_no_clients() {
        let mgr = McpManager::new();
        assert!(mgr.server_instructions().is_empty());
    }

    #[test]
    fn server_instructions_skips_unconnected_servers() {
        let mut mgr = McpManager::new();
        let mut c = McpClient::new("halfdead".into(), dummy_config());
        c.set_status_for_test(McpClientStatus::Failed);
        c.set_instructions_for_test(Some("will be ignored".into()));
        mgr.insert_client_for_test(c);
        assert!(
            mgr.server_instructions().is_empty(),
            "only Connected servers should contribute instructions"
        );
    }

    #[test]
    fn server_instructions_skips_connected_without_instructions() {
        let mut mgr = McpManager::new();
        let mut c = McpClient::new("silent".into(), dummy_config());
        c.set_status_for_test(McpClientStatus::Connected);
        // No instructions set — server didn't return any.
        mgr.insert_client_for_test(c);
        assert!(mgr.server_instructions().is_empty());
    }

    #[test]
    fn server_instructions_returns_connected_with_instructions_sorted() {
        let mut mgr = McpManager::new();
        // Insert in reverse alpha order to verify sorting.
        for (name, instr) in [
            ("zebra", "Z guidance"),
            ("alpha", "A guidance"),
            ("middle", "M guidance"),
        ] {
            let mut c = McpClient::new(name.into(), dummy_config());
            c.set_status_for_test(McpClientStatus::Connected);
            c.set_instructions_for_test(Some(instr.into()));
            mgr.insert_client_for_test(c);
        }
        let result = mgr.server_instructions();
        assert_eq!(
            result,
            vec![
                ("alpha".to_string(), "A guidance".to_string()),
                ("middle".to_string(), "M guidance".to_string()),
                ("zebra".to_string(), "Z guidance".to_string()),
            ],
            "results must be sorted by server name for stable prompt rendering"
        );
    }
}
