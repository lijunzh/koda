//! Single MCP server client — wraps rmcp connection lifecycle.
//!
//! Each `McpClient` owns one connection to one MCP server.
//! It handles spawning (stdio) or connecting (HTTP), initialization,
//! tool discovery, and tool invocation.

use std::collections::HashMap;
use std::ffi::OsString;
use std::time::Duration;

use crate::elicitation::KodaClientHandler;
use anyhow::{Context, Result};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ClientConfig, ProtocolVersion};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::child_process::TokioChildProcess;
use serde_json::Value;
use tokio::process::Command;

use super::config::{McpServerConfig, McpTransport};
use super::manager::{address_only, without_secrets_of, without_url_secrets};
use super::tool_bridge::McpToolAnnotations;
use koda_providers::ToolDefinition;
use koda_sandbox::url_guard::is_safe_url;

/// Connection status of a single MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpClientStatus {
    /// Not yet connected.
    Disconnected,
    /// Connection in progress.
    Connecting,
    /// Connected and ready.
    Connected,
    /// Connection failed.
    Failed,
}

/// A discovered MCP tool with its Koda-side definition and annotations.
#[derive(Debug, Clone)]
pub struct DiscoveredTool {
    /// Koda tool definition (qualified name, description, schema).
    pub definition: ToolDefinition,
    /// MCP annotations for trust classification.
    pub annotations: McpToolAnnotations,
    /// Original (unqualified) tool name on the MCP server.
    pub original_name: String,
}

/// How long a server that says it has resources gets to list them.
const RESOURCES_WAIT: Duration = Duration::from_secs(10);

/// How long a stdio server gets to stop once its input closes, before
/// `SIGTERM`.
const EOF_GRACE: std::time::Duration = std::time::Duration::from_secs(1);
/// How long it gets after `SIGTERM`, before it is killed: Codex's
/// (`PROCESS_GROUP_TERM_GRACE_PERIOD`). With [`EOF_GRACE`], under the four
/// seconds a thread has to stop.
const TERM_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// The process group of a stdio server that is to stop, killed if this is
/// dropped before it has: a thread cut off as Koda exits takes its server
/// with it, as Codex's `KillProcessGroupOnDrop` does.
#[cfg(unix)]
struct StoppingGroup(Option<i32>);

#[cfg(unix)]
impl StoppingGroup {
    /// Send `signal`; whether anything in the group was there to get it.
    fn signal(&self, signal: i32) -> bool {
        // SAFETY: kill touches no memory. The group is the server's own:
        // its id isn't given out again while anything is in it, and it is
        // asked for only until it was seen empty.
        self.0
            .is_some_and(|group| unsafe { libc::kill(-group, signal) } == 0)
    }

    /// `SIGTERM`, then a kill for what is left. Returns once it is gone, or
    /// a second after the kill, as Codex's does.
    async fn end(mut self) {
        for (signal, wait) in [(libc::SIGTERM, TERM_GRACE), (libc::SIGKILL, EOF_GRACE)] {
            let deadline = tokio::time::Instant::now() + wait;
            let mut there = self.signal(signal);
            while there && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                there = self.signal(0);
            }
            if !there {
                break;
            }
        }
        self.0 = None;
    }
}

#[cfg(unix)]
impl Drop for StoppingGroup {
    fn drop(&mut self) {
        self.signal(libc::SIGKILL);
    }
}

/// Client for a single MCP server.
pub struct McpClient {
    /// Server name (user-assigned, e.g. "playwright").
    name: String,
    /// Server configuration.
    config: McpServerConfig,
    /// Running rmcp service (None when disconnected).
    service: Option<RunningService<RoleClient, KodaClientHandler>>,
    /// What a stdio server writes to stderr.
    stderr: crate::stderr::Stderr,
    /// The process group of a stdio server running, to end it by.
    process_group: Option<i32>,
    /// Who answers the server's requests for input.
    elicitor: crate::elicitation::ElicitorSlot,
    /// The server's requests for input the user hasn't answered yet.
    asking: crate::elicitation::Asking,
    /// Discovered tools after connection.
    tools: Vec<DiscoveredTool>,
    /// Current connection status.
    status: McpClientStatus,
    /// Error message from the last failed connection attempt.
    last_error: Option<String>,
    /// Optional human-readable instructions returned by the server during
    /// `initialize`. Injected into the system prompt so the model picks up
    /// per-server guidance (#922). `None` when the server provides none.
    instructions: Option<String>,
    /// The resources the server offers, for `@server:uri` mentions; empty
    /// when it offers none.
    resources: Vec<ResourceSummary>,
}

/// One resource a server offers, as `resources/list` gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceSummary {
    /// Its URI, as `@server:<uri>` names it.
    pub uri: String,
    /// Its name.
    pub name: String,
    /// A title for people, if any.
    pub title: Option<String>,
    /// What it is, as the server says.
    pub description: Option<String>,
    /// Its MIME type, if known.
    pub mime_type: Option<String>,
}

/// One resource template a server offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceTemplateSummary {
    /// Its URI template (RFC 6570).
    pub uri_template: String,
    /// Its name.
    pub name: String,
    /// What it is, as the server says.
    pub description: Option<String>,
    /// The MIME type of what it gives, if known.
    pub mime_type: Option<String>,
}

/// What reading a resource gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceContent {
    /// Text.
    Text {
        /// Its MIME type, if known.
        mime_type: Option<String>,
        /// The text.
        text: String,
    },
    /// Bytes, base64-encoded.
    Blob {
        /// Its MIME type, if known.
        mime_type: Option<String>,
        /// The bytes, base64.
        blob: String,
    },
}

/// An MCP Apps page for a host to draw, not content to read, which Claude
/// Code leaves out of its `@` list: a `ui://` URI or that media type.
fn is_ui_resource(resource: &rmcp::model::Resource) -> bool {
    resource.uri.starts_with("ui://")
        || resource
            .mime_type
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("text/html;profile=mcp-app"))
}

impl McpClient {
    /// Create a new (disconnected) client for the given server.
    pub fn new(name: String, config: McpServerConfig) -> Self {
        Self {
            name,
            config,
            service: None,
            stderr: Default::default(),
            process_group: None,
            tools: Vec::new(),
            status: McpClientStatus::Disconnected,
            last_error: None,
            instructions: None,
            resources: Vec::new(),
            elicitor: Default::default(),
            asking: Default::default(),
        }
    }

    /// Let `elicitor` answer the server's requests for input.
    pub fn with_elicitor(mut self, elicitor: crate::elicitation::ElicitorSlot) -> Self {
        self.elicitor = elicitor;
        self
    }

    /// A failed call's error without the key the server's own address may
    /// carry: the model reads it.
    fn scrubbed(&self, e: anyhow::Error) -> anyhow::Error {
        match &self.config.transport {
            McpTransport::Http { url, .. } => {
                anyhow::anyhow!(without_secrets_of(url, &format!("{e:#}")))
            }
            McpTransport::Stdio { .. } => e,
        }
    }

    /// Koda's side of the connection.
    fn handler(&self) -> KodaClientHandler {
        KodaClientHandler::new(
            self.name.clone(),
            client_config(),
            self.elicitor.clone(),
            self.asking.clone(),
        )
    }

    /// A stand-in for a server whose startup is under way: it has no tools
    /// until the real client replaces it.
    pub(crate) fn starting(name: String, config: McpServerConfig) -> Self {
        let mut client = Self::new(name, config);
        client.status = McpClientStatus::Connecting;
        client
    }

    /// The server's config.
    pub fn config(&self) -> &McpServerConfig {
        &self.config
    }

    /// Server name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Current connection status. A server that has gone since it connected,
    /// such as one that crashed, has failed.
    pub fn status(&self) -> McpClientStatus {
        if self.has_gone() {
            return McpClientStatus::Failed;
        }
        self.status
    }

    fn has_gone(&self) -> bool {
        self.status == McpClientStatus::Connected
            && self
                .service
                .as_ref()
                .is_some_and(|service| service.is_transport_closed())
    }

    /// Why it failed (if status is Failed), in Koda's words: what the model
    /// may read as such.
    pub fn failure(&self) -> Option<&str> {
        if self.has_gone() {
            return Some("it stopped after it had started");
        }
        self.last_error.as_deref()
    }

    /// Why it failed (if status is Failed), for the user: with the last lines
    /// the server wrote to stderr, which often say more.
    pub fn last_error(&self) -> Option<String> {
        self.failure().map(|why| self.with_last_words(why))
    }

    fn with_last_words(&self, why: &str) -> String {
        match self.stderr.last_lines() {
            words if words.is_empty() => why.to_string(),
            words => format!("{why}. It wrote: {words}"),
        }
    }

    /// Discovered tools (empty until connected).
    pub fn tools(&self) -> &[DiscoveredTool] {
        &self.tools
    }

    /// The resources the server offers (empty until connected).
    pub fn resources(&self) -> &[ResourceSummary] {
        &self.resources
    }

    /// The server's resource templates, as `resources/templates/list` gives
    /// them: each one's URI template, name and description.
    pub async fn list_resource_templates(&self) -> Result<Vec<ResourceTemplateSummary>> {
        let service = self.service.as_ref().context("not connected")?;
        let offers = service
            .peer()
            .peer_info()
            .is_some_and(|info| info.capabilities.resources.is_some());
        if !offers {
            return Ok(Vec::new());
        }
        // Bounded, so a server that never answers doesn't hold up the rest.
        let limit = Duration::from_secs(self.config.tool_timeout_sec);
        let templates = tokio::time::timeout(limit, service.list_all_resource_templates())
            .await
            .with_context(|| format!("no resource templates within {}s", limit.as_secs()))?
            .context("couldn't list resource templates")
            .map_err(|e| self.scrubbed(e))?;
        Ok(templates
            .into_iter()
            .map(|t| ResourceTemplateSummary {
                uri_template: t.uri_template.clone(),
                name: t.name.clone(),
                description: t.description.clone(),
                mime_type: t.mime_type.clone(),
            })
            .collect())
    }

    /// Read resource `uri` from the server.
    pub async fn read_resource(&self, uri: &str) -> Result<Vec<ResourceContent>> {
        let service = self.service.as_ref().context("not connected")?;
        let limit = Duration::from_secs(self.config.tool_timeout_sec);
        let read = service.read_resource(rmcp::model::ReadResourceRequestParams::new(uri));
        // The time a user takes to answer the server isn't the read's.
        let result = self
            .asking
            .timeout(limit, Box::pin(read))
            .await
            .with_context(|| format!("couldn't read {uri} within {}s", limit.as_secs()))?
            .with_context(|| format!("couldn't read {uri}"))
            .map_err(|e| self.scrubbed(e))?;
        Ok(result
            .contents
            .into_iter()
            .filter_map(|content| match content {
                rmcp::model::ResourceContents::TextResourceContents {
                    mime_type, text, ..
                } => Some(ResourceContent::Text { mime_type, text }),
                rmcp::model::ResourceContents::BlobResourceContents {
                    mime_type, blob, ..
                } => Some(ResourceContent::Blob { mime_type, blob }),
                // A kind of content newer than Koda knows.
                _ => None,
            })
            .collect())
    }

    /// Server-provided instructions from the `initialize` response, if any.
    /// Returns `None` if disconnected or the server didn't provide instructions.
    pub fn instructions(&self) -> Option<&str> {
        self.instructions.as_deref()
    }

    /// Connect to the MCP server, initialize, and discover tools.
    ///
    /// Dispatches to stdio or HTTP transport based on config.
    pub async fn connect(&mut self) -> Result<()> {
        self.status = McpClientStatus::Connecting;
        self.last_error = None;

        let timeout = Duration::from_secs(self.config.startup_timeout_sec);

        match tokio::time::timeout(timeout, self.connect_inner()).await {
            Ok(Ok(())) => {
                self.discover_resources().await;
                let transport_label = match &self.config.transport {
                    McpTransport::Stdio { .. } => "stdio",
                    McpTransport::Http { .. } => "http",
                };
                self.status = McpClientStatus::Connected;
                tracing::info!(
                    server = %self.name,
                    transport = transport_label,
                    tools = self.tools.len(),
                    "MCP server connected"
                );
                Ok(())
            }
            Ok(Err(e)) => {
                self.status = McpClientStatus::Failed;
                self.stderr.settle().await;
                // `/mcp` shows it, causes included, and an address may carry
                // a key.
                let why = without_url_secrets(&format!("{e:#}"));
                tracing::warn!(
                    server = %self.name,
                    error = %why,
                    "MCP server connection failed"
                );
                self.last_error = Some(why);
                let said = self.with_last_words(&format!("{e:#}"));
                if said == format!("{e:#}") {
                    Err(e)
                } else {
                    Err(anyhow::anyhow!(said))
                }
            }
            Err(_) => {
                self.status = McpClientStatus::Failed;
                let msg = format!(
                    "MCP server '{}' startup timed out after {}s",
                    self.name, self.config.startup_timeout_sec
                );
                self.last_error = Some(msg.clone());
                tracing::warn!(server = %self.name, "{msg}");
                Err(anyhow::anyhow!(self.with_last_words(&msg)))
            }
        }
    }

    /// Inner connect logic — dispatches to the right transport.
    async fn connect_inner(&mut self) -> Result<()> {
        // Clone transport to avoid borrowing self.config while calling &mut self methods.
        let transport = self.config.transport.clone();
        match transport {
            McpTransport::Stdio {
                ref command,
                ref args,
                ref env,
                ref env_vars,
                ref cwd,
            } => {
                for name in env_vars {
                    if !env.contains_key(name) && named_var(name).is_none() {
                        let name = name_only(name);
                        tracing::warn!(
                            server = %self.name,
                            "`env_vars` passes nothing on for {name}: \
                             it takes the name of a variable set in Koda's environment"
                        );
                    }
                }
                // What it was given by name may be a key: the values are taken
                // out of what it writes.
                let given: Vec<String> = env
                    .values()
                    .cloned()
                    .chain(env_vars.iter().filter_map(|name| {
                        named_var(name).map(|value| value.to_string_lossy().into_owned())
                    }))
                    .collect();
                self.stderr = crate::stderr::Stderr::new(&self.name, given);
                let env = server_env(env, env_vars)?;
                self.connect_stdio(command, args, env, cwd.as_deref()).await
            }
            McpTransport::Http {
                ref url,
                ref bearer_token_env_var,
                ref headers,
            } => {
                let token = bearer_token(bearer_token_env_var.as_deref())?;
                self.connect_http(url, token.as_deref(), headers).await
            }
        }
    }

    /// Connect via stdio transport (spawn child process).
    async fn connect_stdio(
        &mut self,
        command: &str,
        args: &[String],
        env: HashMap<OsString, OsString>,
        cwd: Option<&str>,
    ) -> Result<()> {
        let mut cmd = Command::new(command);
        cmd.args(args).env_clear().envs(env);
        if let Some(cwd) = cwd {
            cmd.current_dir(cwd);
        }
        // It runs as long as the thread, so if it kept a pipe of another
        // command's, whoever reads that pipe would wait as long. Codex's
        // servers get no other files either.
        koda_sandbox::descriptors::stdio_only(&mut cmd);

        // Its stderr is Koda's to log: the terminal UI is drawn where it would
        // land.
        let (transport, stderr) = TokioChildProcess::builder(cmd)
            .stderr(std::process::Stdio::piped())
            .spawn()
            .context("failed to spawn MCP server process")?;
        if let Some(stderr) = stderr {
            self.stderr.follow(stderr);
        }
        // rmcp starts it as the leader of a group of its own, and ends it
        // itself if the handshake fails.
        let group = transport.id().and_then(|id| id.try_into().ok());
        let service = self
            .handler()
            .serve(transport)
            .await
            .context("MCP handshake failed")?;
        self.process_group = group;
        self.finish_handshake(service).await
    }

    /// Connect via Streamable HTTP transport.
    async fn connect_http(
        &mut self,
        url: &str,
        bearer_token: Option<&str>,
        headers: &std::collections::HashMap<String, String>,
    ) -> Result<()> {
        // SSRF protection: reject private/internal URLs before opening any connection.
        if !is_safe_url(url) {
            anyhow::bail!(
                "MCP HTTP URL '{}' is not allowed: private, loopback, or link-local \
                 addresses are blocked to prevent SSRF attacks",
                address_only(url)
            );
        }

        self.connect_http_unchecked(url, bearer_token, headers)
            .await
    }

    /// Streamable HTTP connect after the SSRF check.
    async fn connect_http_unchecked(
        &mut self,
        url: &str,
        bearer_token: Option<&str>,
        headers: &std::collections::HashMap<String, String>,
    ) -> Result<()> {
        use http::{HeaderName, HeaderValue};
        use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;

        // Warn if sending a bearer token over plaintext HTTP.
        if bearer_token.is_some() && url.starts_with("http://") {
            tracing::warn!(
                server = %self.name,
                url = %address_only(url),
                "MCP bearer token is being sent over plaintext HTTP — use HTTPS in production"
            );
        }

        let mut config = StreamableHttpClientTransportConfig::with_uri(url);

        // Set bearer token.  rmcp's StreamableHttpClientTransport passes
        // auth_header to reqwest's `bearer_auth()`, which prepends "Bearer "
        // automatically — so we store the raw token, not "Bearer {token}".
        if let Some(token) = bearer_token {
            config.auth_header = Some(token.to_string());
        }

        // Set custom headers.
        if !headers.is_empty() {
            let mut header_map = std::collections::HashMap::new();
            for (k, v) in headers {
                let name = HeaderName::try_from(k.as_str())
                    .with_context(|| format!("invalid HTTP header name: {k}"))?;
                let value = HeaderValue::try_from(v.as_str())
                    .with_context(|| format!("invalid HTTP header value for {k}"))?;
                header_map.insert(name, value);
            }
            config.custom_headers = header_map;
        }

        // Enable session recovery for remote servers.
        config.reinit_on_expired_session = true;

        // A server Koda has signed in to (`koda mcp login`), when no
        // bearer token is configured: rmcp's AuthClient adds the stored
        // token to each request and refreshes it.
        let signed_in = if bearer_token.is_none() {
            crate::oauth::authorized_client(&self.name, url, mcp_http_client()?).await?
        } else {
            None
        };
        let service = match signed_in {
            Some(client) => {
                let transport = StreamableHttpClientTransport::with_client(client, config);
                self.handler().serve(transport).await
            }
            None => {
                let transport =
                    StreamableHttpClientTransport::with_client(mcp_http_client()?, config);
                self.handler().serve(transport).await
            }
        };
        let service = service.map_err(|e| {
            let e = anyhow::Error::new(e).context("MCP HTTP handshake failed");
            self.explain_auth_failure(e, url, bearer_token.is_some())
        })?;
        self.finish_handshake(service).await
    }

    /// A handshake refused for want of a sign-in says how to sign in, as
    /// Codex marks such a server "not logged in".
    fn explain_auth_failure(
        &self,
        error: anyhow::Error,
        url: &str,
        has_token: bool,
    ) -> anyhow::Error {
        let text = format!("{error:#}");
        let refused = text.contains("401")
            || text.contains("Unauthorized")
            || text.contains("Auth required")
            || text.contains("AuthRequired");
        if !refused || has_token {
            return error;
        }
        let name = &self.name;
        let how = if crate::oauth::has_credentials(name, url) {
            format!("its sign-in has expired or was revoked: run `koda mcp login {name}`")
        } else {
            format!("it needs a sign-in: run `koda mcp login {name}`")
        };
        let text = without_url_secrets(&text);
        tracing::debug!(server = %name, error = %text, "MCP server refused the connection");
        anyhow::anyhow!("{name} refused the connection; {how}")
    }

    /// Common post-handshake bookkeeping shared by stdio + HTTP connect paths.
    /// Captures the server's `instructions` (#922) and discovers tools.
    async fn finish_handshake(
        &mut self,
        service: RunningService<RoleClient, KodaClientHandler>,
    ) -> Result<()> {
        // Capture server-provided instructions before storing the service so
        // we don't have to re-borrow it. Filter empties to keep prompt clean.
        self.instructions = service
            .peer()
            .peer_info()
            .and_then(|info| info.instructions.clone())
            .filter(|s| !s.trim().is_empty());
        self.service = Some(service);
        self.discover_tools().await
    }

    /// List the server's resources, if it offers any. A server whose list
    /// fails still connects: its tools work without them. So the list has a
    /// time of its own ([`RESOURCES_WAIT`]), after the one for starting.
    async fn discover_resources(&mut self) {
        self.resources.clear();
        let Some(service) = self.service.as_ref() else {
            return;
        };
        let offers = service
            .peer()
            .peer_info()
            .is_some_and(|info| info.capabilities.resources.is_some());
        if !offers {
            return;
        }
        let limit = RESOURCES_WAIT.min(Duration::from_secs(self.config.startup_timeout_sec));
        match tokio::time::timeout(limit, service.list_all_resources()).await {
            Err(_) => {
                tracing::warn!(
                    server = %self.name,
                    "no list of MCP resources within {}s",
                    limit.as_secs()
                );
            }
            Ok(Ok(resources)) => {
                self.resources = resources
                    .into_iter()
                    .filter(|r| !is_ui_resource(r))
                    .map(|r| ResourceSummary {
                        uri: r.uri.clone(),
                        name: r.name.clone(),
                        title: r.title.clone(),
                        description: r.description.clone(),
                        mime_type: r.mime_type.clone(),
                    })
                    .collect();
            }
            Ok(Err(e)) => {
                let why = without_url_secrets(&e.to_string());
                tracing::warn!(server = %self.name, "couldn't list MCP resources: {why}");
            }
        }
    }

    /// Fetch the tool list from the connected server, every page of it.
    async fn discover_tools(&mut self) -> Result<()> {
        let service = self.service.as_ref().context("not connected")?;

        let listed = service
            .list_all_tools()
            .await
            .context("failed to list MCP tools")?;

        self.tools.clear();

        for tool in &listed {
            let tool_name: &str = &tool.name;
            let name = super::tool_bridge::name_for_model(
                &super::tool_bridge::format_mcp_tool_name(&self.name, tool_name),
            );
            if self.tools.iter().any(|known| known.definition.name == name) {
                tracing::warn!(server = %self.name, tool = %tool_name, "MCP tool listed twice");
                continue;
            }

            // Apply tool filtering.
            if !self.config.is_tool_allowed(tool_name) {
                tracing::debug!(
                    server = %self.name,
                    tool = %tool_name,
                    "MCP tool filtered out by config"
                );
                continue;
            }

            let (mut definition, annotations) =
                super::tool_bridge::mcp_tool_to_definition(&self.name, name, tool);
            // An unusually large schema is shrunk, as Codex shrinks it.
            super::schema::compact(&mut definition.parameters, self.config.schema_max_bytes());

            self.tools.push(DiscoveredTool {
                definition,
                annotations,
                original_name: tool_name.to_string(),
            });
        }

        Ok(())
    }

    /// Call a tool on this MCP server.
    ///
    /// `tool_name` is the original (unqualified) name on the server.
    /// `arguments` is the JSON arguments value.
    pub async fn call_tool(
        &self,
        tool_name: &str,
        arguments: Value,
    ) -> Result<rmcp::model::CallToolResult> {
        let service = self.service.as_ref().context("MCP server not connected")?;

        let timeout = Duration::from_secs(self.config.tool_timeout_sec);

        let mut params = CallToolRequestParams::new(tool_name.to_string());
        if let Value::Object(map) = arguments {
            params.arguments = Some(map);
        }

        // The time a user takes to answer the server isn't the tool's.
        // Boxed: the call is large, and a sub-agent's runs on its parent's
        // stack, inside the parent's own loop.
        let result = self
            .asking
            .timeout(timeout, Box::pin(service.call_tool(params)))
            .await
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "MCP tool call '{}' on server '{}' timed out after {}s",
                    tool_name,
                    self.name,
                    self.config.tool_timeout_sec
                )
            })?
            .context("MCP tool call failed")
            .map_err(|e| self.scrubbed(e))?;

        Ok(result)
    }

    /// Disconnect from the MCP server.
    pub async fn disconnect(&mut self) {
        if let Some(mut service) = self.service.take() {
            // The MCP spec's stdio shutdown: the server's input closes, then
            // `SIGTERM`, then a kill. rmcp's own takes three seconds a step
            // in the background, which Koda exiting cuts off, leaving the
            // server running; Codex ends one's process group even as it
            // exits. An HTTP session is let go, as in Codex.
            if matches!(self.config.transport, McpTransport::Stdio { .. }) {
                #[cfg(unix)]
                let mut group = StoppingGroup(self.process_group.take());
                match service.close_with_timeout(EOF_GRACE).await {
                    Ok(None) => {
                        tracing::warn!(server = %self.name, "MCP server still running; ending it");
                        #[cfg(unix)]
                        group.end().await;
                    }
                    // It has stopped, or rmcp has stopped it.
                    _ => {
                        #[cfg(unix)]
                        group.0.take();
                    }
                }
            } else {
                drop(service);
            }
        }
        self.process_group = None;
        self.tools.clear();
        self.status = McpClientStatus::Disconnected;
        self.last_error = None;
        tracing::info!(server = %self.name, "MCP server disconnected");
    }
}

impl McpClient {
    /// Force status to a specific value (test-only).
    #[cfg(test)]
    pub(crate) fn set_status_for_test(&mut self, status: McpClientStatus) {
        self.status = status;
    }

    /// Force server instructions (test-only). Pass `None` to clear.
    #[cfg(test)]
    pub(crate) fn set_instructions_for_test(&mut self, instructions: Option<String>) {
        self.instructions = instructions;
    }

    /// Force last error (test-only).
    #[cfg(test)]
    pub(crate) fn set_last_error_for_test(&mut self, err: Option<String>) {
        self.last_error = err;
    }

    /// Inject discovered tools directly (test-only).
    ///
    /// Lets manager-level tests exercise success-path code (annotation
    /// caching, `all_tool_definitions`, status summaries) without
    /// spawning a real MCP server subprocess.
    #[cfg(test)]
    pub(crate) fn set_tools_for_test(&mut self, tools: Vec<DiscoveredTool>) {
        self.tools = tools;
    }

    /// Connect an HTTP server without the SSRF check (test-only).
    ///
    /// Everything else matches [`connect`](Self::connect): the same
    /// transport, redirect policy and handshake, so tests can run them
    /// against servers on loopback.
    #[cfg(test)]
    pub(crate) async fn connect_http_without_ssrf_guard_for_test(&mut self) -> Result<()> {
        let McpTransport::Http {
            url,
            bearer_token_env_var,
            headers,
        } = self.config.transport.clone()
        else {
            anyhow::bail!("not an HTTP MCP server config");
        };
        let token = bearer_token(bearer_token_env_var.as_deref())?;
        self.connect_http_unchecked(&url, token.as_deref(), &headers)
            .await?;
        self.discover_resources().await;
        self.status = McpClientStatus::Connected;
        Ok(())
    }
}

/// Client side of the MCP handshake, shared by stdio and HTTP.
///
/// Koda starts every server with the legacy `initialize` handshake and
/// offers the newest protocol version that still has one (2025-11-25).
/// The server answers with the version it speaks, so older servers
/// negotiate down. rmcp 3.x defaults to 2026-07-28, which drops
/// `initialize`; offering it there would ask legacy servers for a version
/// they don't know.
fn client_config() -> ClientConfig {
    ClientConfig::default().with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE)
}

/// HTTP client for Streamable HTTP MCP servers.
///
/// Redirect policy, chosen here rather than inherited from rmcp: follow
/// only same-origin 307 and 308 redirects (they keep the method and the
/// JSON-RPC body), up to 10 hops. Any other redirect is handed back to
/// rmcp unfollowed and the request fails. Following a cross-origin
/// redirect would send the bearer token and custom headers to another
/// host (GHSA-9g45-5xwm-f3wc) and skip the SSRF check on the configured
/// URL; following a 301, 302 or 303 would turn the POST into a bodyless
/// GET.
fn mcp_http_client() -> Result<reqwest::Client> {
    const MAX_REDIRECTS: usize = 10;

    let policy = reqwest::redirect::Policy::custom(|attempt| {
        let preserves_body = matches!(
            attempt.status(),
            reqwest::StatusCode::TEMPORARY_REDIRECT | reqwest::StatusCode::PERMANENT_REDIRECT
        );
        let same_origin = attempt
            .previous()
            .first()
            .is_some_and(|original| original.origin() == attempt.url().origin());
        if !preserves_body || !same_origin {
            attempt.stop()
        } else if attempt.previous().len() > MAX_REDIRECTS {
            attempt.error(format!("exceeded {MAX_REDIRECTS} redirects"))
        } else {
            attempt.follow()
        }
    });

    reqwest::Client::builder()
        // Matches rmcp's default client: idle pooled connections stall
        // ~40 ms on Linux delayed ACKs when a body wasn't fully read.
        .pool_max_idle_per_host(0)
        .redirect(policy)
        .build()
        .context("failed to build MCP HTTP client")
}

/// The variables of Koda's environment every stdio server gets, as Codex's
/// `DEFAULT_ENV_VARS`: who and where the user is, and how to find programs.
const DEFAULT_ENV_VARS: &[&str] = &[
    "HOME",
    "LOGNAME",
    "PATH",
    "SHELL",
    "USER",
    "__CF_USER_TEXT_ENCODING",
    "LANG",
    "LC_ALL",
    "TERM",
    "TMPDIR",
    "TZ",
];

/// The variables that name a file of extra certificate authorities, as
/// Codex's `CUSTOM_CA_ENV_KEYS` without `CODEX_CA_CERTIFICATE`, its own:
/// behind a proxy that has its own authority, a server without them can't
/// make an HTTPS connection.
const CA_ENV_VARS: &[&str] = &[
    "SSL_CERT_FILE",
    "REQUESTS_CA_BUNDLE",
    "CURL_CA_BUNDLE",
    "NODE_EXTRA_CA_CERTS",
    "GIT_SSL_CAINFO",
    "CARGO_HTTP_CAINFO",
    "PIP_CERT",
    "BUNDLE_SSL_CA_CERT",
    "npm_config_cafile",
    "NPM_CONFIG_CAFILE",
];

/// The whole environment of a stdio server, as Codex builds it
/// (`create_env_for_mcp_server`): the variables above and those `env_vars`
/// names, where Koda has them, then those `env` sets. The rest of Koda's
/// environment, exported API keys included, isn't the server's to read.
fn server_env(
    env: &HashMap<String, String>,
    env_vars: &[String],
) -> Result<HashMap<OsString, OsString>> {
    let mut all: HashMap<OsString, OsString> = DEFAULT_ENV_VARS
        .iter()
        .copied()
        .chain(env_vars.iter().map(String::as_str))
        .filter_map(|name| Some((name.into(), named_var(name)?)))
        .collect();
    for name in CA_ENV_VARS {
        if let Some(file) = std::env::var_os(name).filter(|file| !file.is_empty()) {
            // The server may start in another folder.
            let file = std::path::absolute(file).with_context(|| format!("${name}"))?;
            all.insert(name.into(), file.into());
        }
    }
    for (name, value) in env {
        // npm reads its variable in either case, so one set here replaces
        // the other spelling too.
        if CA_ENV_VARS.iter().any(|ca| ca.eq_ignore_ascii_case(name)) {
            all.retain(|key, _| !key.eq_ignore_ascii_case(name));
        }
        all.insert(name.into(), value.into());
    }
    Ok(all)
}

/// The variable `name` of Koda's environment. No variable has a `=` in its
/// name, but `getenv` can find one for `TOKEN=value`, written by mistake:
/// macOS's stops reading the name at the `=`, and finds `TOKEN`. The server
/// would get a variable `TOKEN` whose value is garbled, as Codex's does;
/// here it gets none, and the log says so.
fn named_var(name: &str) -> Option<OsString> {
    if name.contains('=') {
        return None;
    }
    std::env::var_os(name)
}

/// What to show of an entry that should be a variable's name. Someone may
/// have written `TOKEN=value` there: the value stays out of the log and
/// `/mcp`.
fn name_only(entry: &str) -> &str {
    entry.split_once('=').map_or(entry, |(name, _)| name)
}

/// The bearer token from the environment variable `var` names, as Codex's
/// `bearer_token_env_var`. A named variable that is unset or empty is an
/// error, so the server fails with the reason instead of an unexplained 401.
/// `TOKEN=value` names none, even where `TOKEN` is set, and has a message of
/// its own, since "isn't set" would send the user to look at `TOKEN`.
fn bearer_token(var: Option<&str>) -> Result<Option<String>> {
    let Some(var) = var else {
        return Ok(None);
    };
    match named_var(var).and_then(|token| token.into_string().ok()) {
        Some(token) if !token.is_empty() => Ok(Some(token)),
        _ if var.contains('=') => anyhow::bail!(
            "no bearer token for {}: `bearer_token_env_var` takes the variable's name alone, \
             without a `=` after it",
            name_only(var)
        ),
        _ => anyhow::bail!("the environment variable {var} for the bearer token isn't set"),
    }
}

/// A client dropped with its stdio server running, as when its thread is
/// cut off, kills it: rmcp's own cleanup is a task that an exiting runtime
/// never runs. A server that has ended is left alone, since its id may be
/// another process's by now.
impl Drop for McpClient {
    fn drop(&mut self) {
        let Some(service) = &self.service else {
            return;
        };
        tracing::debug!(server = %self.name, "McpClient dropped while still connected");
        #[cfg(unix)]
        if !service.is_transport_closed() {
            drop(StoppingGroup(self.process_group));
        }
        #[cfg(not(unix))]
        let _ = service;
    }
}
