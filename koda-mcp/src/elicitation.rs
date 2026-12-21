//! MCP elicitation: a server asking the user for input in the middle of a
//! tool call (`elicitation/create`), as Codex and Claude Code answer it.
//!
//! Koda tells servers it can elicit, in form mode (fields from a flat JSON
//! Schema) and URL mode (a page to visit). A request goes to the session's
//! [`Elicitor`](crate::elicitation::Elicitor), which the host fills: it asks the client
//! (`mcpServer/elicitation/request`), or declines when nobody can answer, as
//! in `koda exec`. Without an elicitor, Koda declines.

use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use rmcp::model::{
    ClientCapabilities, ClientConfig, ElicitRequestParams, ElicitResult, ElicitationAction,
    ElicitationCapability, FormElicitationCapability, UrlElicitationCapability,
};
use rmcp::service::{RequestContext, RoleClient};
use rmcp::{ClientHandler, ErrorData as McpError};
use tokio::sync::watch;
use tokio::time::Instant;

/// What a server asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct ElicitationRequest {
    /// The server's name.
    pub server: String,
    /// What it says it needs.
    pub message: String,
    /// Form mode: the fields, as a JSON Schema object.
    pub requested_schema: Option<serde_json::Value>,
    /// URL mode: the page to visit.
    pub url: Option<String>,
}

/// What the user did.
#[derive(Debug, Clone, PartialEq)]
pub enum ElicitationAnswer {
    /// Gave the fields' values (form) or visited the page (URL).
    Accept(Option<serde_json::Value>),
    /// Said no; the tool goes on without it.
    Decline,
    /// Dismissed it without an answer, as Esc closes a form; the server
    /// decides what its tool does then, and the turn goes on.
    Cancel,
}

/// Who answers a server's request for input.
#[async_trait::async_trait]
pub trait Elicitor: Send + Sync {
    async fn elicit(&self, request: ElicitationRequest) -> ElicitationAnswer;
}

/// The session's elicitor, shared with every client so one the host sets
/// after a server started still answers it.
#[derive(Clone, Default)]
pub struct ElicitorSlot(Arc<RwLock<Option<Arc<dyn Elicitor>>>>);

impl ElicitorSlot {
    pub fn set(&self, elicitor: Arc<dyn Elicitor>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = Some(elicitor);
    }

    fn get(&self) -> Option<Arc<dyn Elicitor>> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// How many of a server's requests for input wait for the user's answer.
#[derive(Clone)]
pub(crate) struct Asking(Arc<watch::Sender<usize>>);

impl Default for Asking {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(0)))
    }
}

/// One request under way, until it is dropped.
struct Asked(Asking);

impl Drop for Asked {
    fn drop(&mut self) {
        self.0.0.send_modify(|n| *n -= 1);
    }
}

impl Asking {
    fn ask(&self) -> Asked {
        self.0.send_modify(|n| *n += 1);
        Asked(self.clone())
    }

    /// Run `work` for at most `limit`, not counting the time the user is
    /// being asked, as Codex's `active_time_timeout`; `None` when it ran out.
    pub(crate) async fn timeout<T>(
        &self,
        limit: Duration,
        work: impl Future<Output = T>,
    ) -> Option<T> {
        let mut asking = self.0.subscribe();
        let mut left = limit;
        tokio::pin!(work);
        loop {
            let paused = *asking.borrow_and_update() > 0;
            let started = Instant::now();
            tokio::select! {
                biased;
                done = &mut work => return Some(done),
                Ok(()) = asking.changed() => {
                    if !paused {
                        left = left.saturating_sub(started.elapsed());
                    }
                }
                () = tokio::time::sleep(left), if !paused => return None,
            }
        }
    }
}

/// Koda's side of the MCP connection: its client info, and the answer to a
/// server's `elicitation/create`.
#[derive(Clone)]
pub(crate) struct KodaClientHandler {
    pub(crate) server: String,
    pub(crate) info: ClientConfig,
    pub(crate) elicitor: ElicitorSlot,
    pub(crate) asking: Asking,
}

impl KodaClientHandler {
    /// The handler for `server`, saying it can elicit in both modes.
    pub(crate) fn new(
        server: String,
        mut info: ClientConfig,
        elicitor: ElicitorSlot,
        asking: Asking,
    ) -> Self {
        let mut capabilities: ClientCapabilities = info.capabilities.clone();
        capabilities.elicitation = Some(
            ElicitationCapability::new()
                .with_form(FormElicitationCapability::new())
                .with_url(UrlElicitationCapability::default()),
        );
        info.capabilities = capabilities;
        Self {
            server,
            info,
            elicitor,
            asking,
        }
    }
}

impl ClientHandler for KodaClientHandler {
    fn get_info(&self) -> ClientConfig {
        self.info.clone()
    }

    async fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        _context: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, McpError> {
        let request = match request {
            ElicitRequestParams::FormElicitationParams {
                message,
                requested_schema,
                ..
            } => ElicitationRequest {
                server: self.server.clone(),
                message,
                requested_schema: serde_json::to_value(requested_schema).ok(),
                url: None,
            },
            ElicitRequestParams::UrlElicitationParams { message, url, .. } => ElicitationRequest {
                server: self.server.clone(),
                message,
                requested_schema: None,
                url: Some(url),
            },
            // A mode newer than Koda knows: declined.
            _ => return Ok(ElicitResult::new(ElicitationAction::Decline)),
        };
        let answer = match self.elicitor.get() {
            Some(elicitor) => {
                let _asked = self.asking.ask();
                elicitor.elicit(request).await
            }
            None => ElicitationAnswer::Decline,
        };
        Ok(match answer {
            ElicitationAnswer::Accept(content) => {
                let mut result = ElicitResult::new(ElicitationAction::Accept);
                result.content = content;
                result
            }
            ElicitationAnswer::Decline => ElicitResult::new(ElicitationAction::Decline),
            ElicitationAnswer::Cancel => ElicitResult::new(ElicitationAction::Cancel),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Duration = Duration::from_secs(10);

    /// The user's hour over a form isn't counted; the server's own time on
    /// both sides of it is.
    #[tokio::test(start_paused = true)]
    async fn a_tools_time_limit_waits_while_the_user_is_asked() {
        for (after, finishes) in [(4, true), (6, false)] {
            let asking = Asking::default();
            let tool = async {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let asked = asking.ask();
                tokio::time::sleep(Duration::from_secs(3600)).await;
                drop(asked);
                tokio::time::sleep(Duration::from_secs(after)).await;
            };
            let done = asking.timeout(LIMIT, tool).await.is_some();
            assert_eq!(done, finishes, "{after}s after the answer");
        }
    }
}
