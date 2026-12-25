//! Asking a client: the approver and elicitor a session's engine calls,
//! which send a server request through the sink and wait for its answer,
//! as Codex's `outgoing_message.rs` sends a request and awaits the reply.

use super::*;

/// Sub-agents' approvals, asked of the session's client through the sink, as
/// Claude Code and Codex ask for a sub-agent in the main session.
pub(super) struct HostApprover {
    pub(super) sink: std::sync::Weak<HostSink>,
    /// Where "don't ask again" saves a host, or a repository's commands.
    pub(super) config_file: Option<koda_config::ConfigFile>,
}

/// Withdraws a request when its sub-agent stops waiting for it.
pub(super) struct Asked {
    pub(super) sink: Arc<HostSink>,
    pub(super) id: Option<RequestId>,
}

impl Drop for Asked {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.sink.withdraw(&id);
        }
    }
}

#[async_trait::async_trait]
impl koda_core::approval_flow::Approver for HostApprover {
    async fn approve(
        &self,
        request: koda_core::approval_flow::AgentApproval,
    ) -> Option<ApprovalDecision> {
        let sink = self.sink.upgrade()?;
        let asked = sink.ask_for_agent(request);
        wait_for(sink, asked).await
    }

    fn can_ask(&self) -> bool {
        self.sink.upgrade().is_some_and(|sink| sink.can_ask())
    }

    async fn approve_network(
        &self,
        request: koda_core::network_approval::NetworkApproval,
    ) -> Option<ApprovalDecision> {
        let sink = self.sink.upgrade()?;
        let host = request.host.clone();
        let asked = sink.ask_for_network(request);
        let (decision, answer) = wait_for_answer(sink, asked).await?;
        // "Don't ask again": the host is saved for good, and every session
        // in the process takes it (`config_file::save_host`), as Codex's
        // `applyNetworkPolicyAmendment`.
        let amendment = answer
            .and_then(|answer| answer.ok())
            .and_then(|value| serde_json::from_value::<ToolCallApprovalResponse>(value).ok())
            .and_then(|answer| match answer.decision {
                koda_protocol::item::ApprovalDecision::ApplyNetworkPolicyAmendment {
                    network_policy_amendment,
                } => Some(network_policy_amendment),
                _ => None,
            })
            .filter(|amendment| amendment.host.eq_ignore_ascii_case(&host));
        if let (Some(amendment), Some(file)) = (amendment, &self.config_file) {
            let allow = amendment.action == koda_protocol::item::NetworkPolicyRuleAction::Allow;
            if let Err(error) = crate::config_file::save_host(file, &amendment.host, allow) {
                tracing::warn!(
                    "couldn't save {} for good: {}",
                    amendment.host,
                    error.message
                );
            }
        }
        Some(decision)
    }

    fn save_commands(&self, repository: &std::path::Path, rules: Vec<String>) -> bool {
        let (Some(file), Some(repository)) = (&self.config_file, repository.to_str()) else {
            return false;
        };
        let saved = crate::config_file::save_commands(file, repository, rules);
        if let Err(error) = &saved {
            tracing::warn!(
                "couldn't keep the commands allowed in {repository}: {}",
                error.message
            );
        }
        saved.is_ok()
    }
}

/// The answer to a request [`HostSink`] sent, or Koda's own answer; the
/// request is withdrawn if the waiter goes away first.
pub(super) async fn wait_for(
    sink: Arc<HostSink>,
    asked: Result<ApprovalDecision, (RequestId, oneshot::Receiver<Answer>)>,
) -> Option<ApprovalDecision> {
    wait_for_answer(sink, asked)
        .await
        .map(|(decision, _)| decision)
}

/// [`wait_for`], with the client's answer as it came, when there was one.
async fn wait_for_answer(
    sink: Arc<HostSink>,
    asked: Result<ApprovalDecision, (RequestId, oneshot::Receiver<Answer>)>,
) -> Option<(ApprovalDecision, Option<Answer>)> {
    let (id, answer) = match asked {
        Ok(decision) => return Some((decision, None)),
        Err(asked) => asked,
    };
    let mut asked = Asked {
        sink,
        id: Some(id.clone()),
    };
    let result = answer.await.ok()?;
    // Answered: nothing to withdraw.
    asked.id = None;
    let kept = result.clone();
    match engine_command(RequestKind::Approval, String::new(), result) {
        EngineCommand::ApprovalResponse { decision, .. } => Some((decision, Some(kept))),
        _ => None,
    }
}

/// The session's answer to its MCP servers' requests for input: the
/// client's, through the sink.
pub(super) struct HostElicitor {
    pub(super) sink: std::sync::Weak<HostSink>,
}

#[async_trait::async_trait]
impl koda_core::mcp::elicitation::Elicitor for HostElicitor {
    async fn elicit(
        &self,
        request: koda_core::mcp::elicitation::ElicitationRequest,
    ) -> koda_core::mcp::elicitation::ElicitationAnswer {
        use koda_core::mcp::elicitation::ElicitationAnswer;
        use koda_protocol::mcp::{McpServerElicitationAction, McpServerElicitationRequestResponse};
        let Some(answer) = self.sink.upgrade().and_then(|sink| sink.elicit(request)) else {
            return ElicitationAnswer::Decline;
        };
        // The turn ended, or the client refused or sent no answer we read.
        let Ok(Ok(value)) = answer.await else {
            return ElicitationAnswer::Cancel;
        };
        match serde_json::from_value::<McpServerElicitationRequestResponse>(value) {
            Ok(response) => match response.action {
                McpServerElicitationAction::Accept => ElicitationAnswer::Accept(response.content),
                McpServerElicitationAction::Decline => ElicitationAnswer::Decline,
                McpServerElicitationAction::Cancel => ElicitationAnswer::Cancel,
            },
            Err(e) => {
                tracing::warn!("an elicitation's answer didn't decode: {e}");
                ElicitationAnswer::Cancel
            }
        }
    }
}
