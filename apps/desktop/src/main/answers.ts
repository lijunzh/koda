// Answers to the server's requests, which the page asks for and the main
// process sends only when they fit the request: an approval's yes or no
// (and "for the thread", "for the repository" or a network host's rule for good only when the
// request offered it), a question's
// answer, the loop cap's choice, an MCP server's form. The server takes an
// answer from any client, so an answer that doesn't fit is refused here.

export interface OpenRequest {
  method: string;
  params: Record<string, unknown>;
}

const DECISIONS = new Set(['accept', 'acceptForSession', 'acceptForRepository', 'acceptAlways', 'decline', 'declineAlways', 'cancel']);
const LOOP_CAP = new Set(['continue50', 'continue200', 'stop']);
const ELICITATION = new Set(['accept', 'decline', 'cancel']);

/** Why `result` can't answer `request`, or `null` if it can. */
export function answerRefusal(request: OpenRequest | undefined, result: unknown): string | null {
  if (!request) return 'no such request is waiting';
  const r = (result ?? {}) as Record<string, unknown>;
  switch (request.method) {
    case 'item/toolCall/requestApproval': {
      const d = r.decision;
      if (typeof d === 'string') {
        if (!DECISIONS.has(d)) return `not a decision: ${d}`;
        if (d === 'acceptForSession' && !request.params.allowForSession) return 'this request has no "for the thread"';
        if (d === 'acceptForRepository' && typeof request.params.repository !== 'string') return 'this request has no "for the repository"';
        if ((d === 'acceptAlways' || d === 'declineAlways') && !request.params.macApps) return 'this request has no "in any thread"';
        return null;
      }
      const shaped = (d ?? {}) as {
        declineWithFeedback?: { feedback?: unknown };
        acceptWithMessage?: { text?: unknown; request?: unknown };
        applyNetworkPolicyAmendment?: { networkPolicyAmendment?: { host?: unknown; action?: unknown } };
      };
      if (shaped.applyNetworkPolicyAmendment) {
        return amendmentRefusal(request.params, shaped.applyNetworkPolicyAmendment.networkPolicyAmendment);
      }
      if (shaped.acceptWithMessage) {
        const { text, request: words } = shaped.acceptWithMessage;
        if (!request.params.threadMessage) return 'this request has no message to change';
        return typeof text === 'string' && (words === undefined || typeof words === 'string') ? null : 'a message is text';
      }
      return typeof shaped.declineWithFeedback?.feedback === 'string' ? null : 'not a decision';
    }
    case 'item/tool/requestUserInput':
      return typeof r.answer === 'string' ? null : 'an answer is text';
    case 'turn/loopCap/requestDecision':
      return typeof r.decision === 'string' && LOOP_CAP.has(r.decision) ? null : 'not a loop-cap decision';
    case 'mcpServer/elicitation/request':
      if (typeof r.action !== 'string' || !ELICITATION.has(r.action)) return 'not an elicitation action';
      if (r.action === 'accept' && r.content !== undefined && (typeof r.content !== 'object' || r.content === null)) {
        return "a form's content is an object";
      }
      return null;
    default:
      return `${request.method} isn't answered from the page`;
  }
}

/**
 * Why `amendment` can't answer a network request: "Yes, and don't ask again"
 * saves a host's rule for good, so it is let through only as one of the
 * rules the request itself proposed (its host and its allow or deny). Codex
 * refuses to save an amendment for any host but the one asked about; the
 * server skips saving one too, but still takes its allow as a yes for the
 * thread, even to a request that offered none, so the main process refuses
 * it first, as it does every answer that doesn't fit. Hosts compare without
 * case, as the server's check does.
 */
function amendmentRefusal(params: Record<string, unknown>, amendment: { host?: unknown; action?: unknown } | undefined): string | null {
  const host = amendment?.host;
  const action = amendment?.action;
  if (typeof host !== 'string' || typeof action !== 'string') return 'not a network rule';
  const proposed = Array.isArray(params.proposedNetworkPolicyAmendments) ? params.proposedNetworkPolicyAmendments : [];
  const offered = proposed.some((p) => {
    const rule = (p ?? {}) as { host?: unknown; action?: unknown };
    return typeof rule.host === 'string' && rule.host.toLowerCase() === host.toLowerCase() && rule.action === action;
  });
  return offered ? null : `this request doesn't offer to ${action} ${host} for good`;
}
