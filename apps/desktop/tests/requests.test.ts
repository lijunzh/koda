// What the server waits on the user for, and the answers the main process lets through.
import { describe, expect, it } from 'vitest';
import { answerRefusal } from '../src/main/answers';
import { elicitationEscape, formContent, formFields, forSession, networkAnswers, sessionGrant, withRequests, without } from '../src/renderer/requests';

const ask = (id: number, sessionId = 's1', method = 'item/toolCall/requestApproval') => ({
  jsonrpc: '2.0' as const,
  id,
  method,
  params: { sessionId, tool: 'Bash', detail: 'rm -f a' },
});
const resolved = (requestId: number) => ({ jsonrpc: '2.0' as const, method: 'serverRequest/resolved', params: { requestId } });

describe('requests', () => {
  it('keeps what waits, in order, once each, until it is answered anywhere', () => {
    let pending = withRequests([], [ask(1), ask(2, 's2'), ask(1), { jsonrpc: '2.0', method: 'turn/started', params: {} }]);
    expect(pending.map((p) => p.id)).toEqual([1, 2]);
    expect(forSession([...pending], 's2').map((p) => p.id)).toEqual([2]);
    pending = withRequests(pending, [resolved(1)]);
    expect(pending.map((p) => p.id)).toEqual([2]);
    expect(without(pending, 2)).toEqual([]);
    const same = withRequests(pending, [resolved(99)]);
    expect(same).toBe(pending);
  });

  it("reads an MCP server's form and types its values", () => {
    const fields = formFields({
      type: 'object',
      properties: {
        name: { type: 'string', title: 'Name' },
        count: { type: 'integer' },
        ok: { type: 'boolean' },
        color: { type: 'string', enum: ['red', 'blue'] },
      },
      required: ['name'],
    });
    expect(fields.map((f) => [f.name, f.kind, f.required])).toEqual([
      ['name', 'string', true],
      ['count', 'integer', false],
      ['ok', 'boolean', false],
      ['color', 'enum', false],
    ]);
    expect(formContent(fields, { name: ' Ada ', count: '3', color: 'red' })).toEqual({ name: 'Ada', count: 3, ok: false, color: 'red' });
    expect(formContent(fields, { count: '3' })).toBeNull();
    expect(formContent(fields, { name: 'a', count: '3.5' })).toBeNull();
  });
});

describe("a network request's answers, as Claude Code words them", () => {
  const network = (extra: Record<string, unknown>) =>
    ({
      sessionId: 's1',
      turnId: 't1',
      itemId: 'c1',
      tool: 'Bash',
      detail: 'x',
      allowForSession: true,
      networkApprovalContext: { host: 'github.com', protocol: 'https' },
      ...extra,
    }) as unknown as Parameters<typeof networkAnswers>[0];
  const amendments = [
    { host: 'github.com', action: 'allow' },
    { host: 'github.com', action: 'deny' },
  ];

  it("lets Yes cover the session and saves the host on don't ask again", () => {
    const answers = networkAnswers(network({ proposedNetworkPolicyAmendments: amendments }));
    expect(answers?.host).toBe('github.com');
    expect(answers?.yes).toEqual({ decision: 'acceptForSession' });
    expect(answers?.always).toEqual({
      decision: { applyNetworkPolicyAmendment: { networkPolicyAmendment: { host: 'github.com', action: 'allow' } } },
    });
  });

  it('is none without a proposed allow, or for another request', () => {
    expect(networkAnswers(network({}))).toBeNull();
    expect(networkAnswers(network({ proposedNetworkPolicyAmendments: [{ host: 'github.com', action: 'deny' }] }))).toBeNull();
    expect(networkAnswers(network({ networkApprovalContext: undefined, proposedNetworkPolicyAmendments: amendments }))).toBeNull();
  });
});

describe('the session grant', () => {
  const approval = (extra: Record<string, unknown>) =>
    ({ sessionId: 's1', turnId: 't1', itemId: 'c1', tool: 'Bash', detail: 'x', ...extra }) as unknown as Parameters<typeof sessionGrant>[0];
  const label = (extra: Record<string, unknown>) => {
    const g = sessionGrant(approval(extra));
    return `${g.before}${(g.code ?? []).map((name) => `\`${name}\``).join(', ')}${g.after}`;
  };

  it("names a network request's host for the rest of the session, as the TUI does", () => {
    expect(label({ networkApprovalContext: { host: 'github.com', protocol: 'https' } })).toBe('`github.com` this session');
  });

  it('names a command prefix or the notes vault', () => {
    expect(label({ sessionCommands: ['git push …'] })).toBe('`git push …`');
    expect(label({ sessionCommands: ['git add …', 'git commit …'] })).toBe('`git add …`, `git commit …`');
    expect(label({ grantRoot: '/notes' })).toBe('edits in `/notes`');
  });

  it('says "this session" as words, not code, when there is nothing to name', () => {
    expect(sessionGrant(approval({}))).toEqual({ before: 'this session', after: '' });
  });
});

describe('answers', () => {
  const approval = (allowForSession: boolean) => ({ method: 'item/toolCall/requestApproval', params: { allowForSession } });

  it('lets through an approval that fits the request', () => {
    expect(answerRefusal(approval(false), { decision: 'accept' })).toBeNull();
    expect(answerRefusal(approval(false), { decision: 'cancel' })).toBeNull();
    expect(answerRefusal(approval(false), { decision: { declineWithFeedback: { feedback: 'use git rm' } } })).toBeNull();
    expect(answerRefusal(approval(true), { decision: 'acceptForSession' })).toBeNull();
  });

  it('refuses one that does not', () => {
    expect(answerRefusal(approval(false), { decision: 'acceptForSession' })).toMatch(/for the session/);
    expect(answerRefusal(approval(false), { decision: 'approve' })).toMatch(/not a decision/);
    expect(answerRefusal(approval(false), {})).toMatch(/not a decision/);
    expect(answerRefusal(undefined, { decision: 'accept' })).toMatch(/no such request/);
  });

  it("lets a network host's rule be saved for good only as the request proposed it", () => {
    const network = {
      method: 'item/toolCall/requestApproval',
      params: {
        allowForSession: true,
        networkApprovalContext: { host: 'github.com', protocol: 'https' },
        proposedNetworkPolicyAmendments: [
          { host: 'github.com', action: 'allow' },
          { host: 'github.com', action: 'deny' },
        ],
      },
    };
    const rule = (host: string, action: string) => ({
      decision: { applyNetworkPolicyAmendment: { networkPolicyAmendment: { host, action } } },
    });
    expect(answerRefusal(network, rule('github.com', 'allow'))).toBeNull();
    expect(answerRefusal(network, rule('GitHub.com', 'deny'))).toBeNull();
    expect(answerRefusal(network, rule('evil.example', 'allow'))).toMatch(/doesn't offer/);
    expect(answerRefusal(network, rule('github.com', 'block'))).toMatch(/doesn't offer/);
    expect(answerRefusal(network, { decision: { applyNetworkPolicyAmendment: {} } })).toMatch(/not a network rule/);
    // A request that proposes nothing, such as a command's approval.
    expect(answerRefusal(approval(true), rule('github.com', 'allow'))).toMatch(/doesn't offer/);
  });

  it('checks questions, the loop cap and MCP requests too', () => {
    expect(answerRefusal({ method: 'item/tool/requestUserInput', params: {} }, { answer: 'yes' })).toBeNull();
    expect(answerRefusal({ method: 'item/tool/requestUserInput', params: {} }, { answer: 3 })).not.toBeNull();
    expect(answerRefusal({ method: 'turn/loopCap/requestDecision', params: {} }, { decision: 'continue50' })).toBeNull();
    expect(answerRefusal({ method: 'turn/loopCap/requestDecision', params: {} }, { decision: 'continue9000' })).not.toBeNull();
    const elicit = { method: 'mcpServer/elicitation/request', params: {} };
    expect(answerRefusal(elicit, { action: 'accept', content: { a: 1 } })).toBeNull();
    expect(answerRefusal(elicit, { action: 'accept', content: 'x' })).not.toBeNull();
    expect(answerRefusal({ method: 'something/else', params: {} }, {})).not.toBeNull();
  });
});

describe('Esc at an MCP server\'s request', () => {
  it('declines a page and cancels a form, as Codex and the TUI do', () => {
    expect(elicitationEscape({ url: 'https://auth.example.com/connect' })).toEqual({ action: 'decline' });
    expect(elicitationEscape({ url: null })).toEqual({ action: 'cancel' });
  });
});
