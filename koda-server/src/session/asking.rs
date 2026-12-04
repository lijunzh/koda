//! Asking a client: the approver and elicitor a session's engine calls,
//! which send a server request through the sink and wait for its answer,
//! as Codex's `outgoing_message.rs` sends a request and awaits the reply.

use super::*;

/// Sub-agents' approvals, asked of the session's client through the sink, as
/// Claude Code and Codex ask for a sub-agent in the main session.
pub(super) struct HostApprover {
    pub(super) sink: std::sync::Weak<HostSink>,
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

    async fn approve_network(
        &self,
        request: koda_core::network_approval::NetworkApproval,
    ) -> Option<ApprovalDecision> {
        let sink = self.sink.upgrade()?;
        let asked = sink.ask_for_network(request);
        wait_for(sink, asked).await
    }
}

/// The answer to a request [`HostSink`] sent, or Koda's own answer; the
/// request is withdrawn if the waiter goes away first.
pub(super) async fn wait_for(
    sink: Arc<HostSink>,
    asked: Result<ApprovalDecision, (RequestId, oneshot::Receiver<Answer>)>,
) -> Option<ApprovalDecision> {
    let (id, answer) = match asked {
        Ok(decision) => return Some(decision),
        Err(asked) => asked,
    };
    let mut asked = Asked {
        sink,
        id: Some(id.clone()),
    };
    let result = answer.await.ok()?;
    // Answered: nothing to withdraw.
    asked.id = None;
    match engine_command(RequestKind::Approval, String::new(), result) {
        EngineCommand::ApprovalResponse { decision, .. } => Some(decision),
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
