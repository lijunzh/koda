// What the server waits on the user for, and the answers the main process lets through.
import { describe, expect, it } from 'vitest';
import { answerRefusal } from '../src/main/answers';
import type { ThreadMessageRequest } from '../src/protocol/types.gen';
import { readAllowedCommands, removeAllowedCommand } from '../src/main/allowed-commands';
import { approvalQuestion, elicitationEscape, formContent, folderQuestion, formFields, forThread, messageQuestion, recommendation, withRequests, without } from '../src/renderer/requests';

const ask = (id: number, threadId = 's1', method = 'item/toolCall/requestApproval') => ({
  jsonrpc: '2.0' as const,
  id,
  method,
  params: { threadId, tool: 'Bash', detail: 'rm -f a' },
});
const resolved = (requestId: number) => ({ jsonrpc: '2.0' as const, method: 'serverRequest/resolved', params: { requestId } });

describe('requests', () => {
  it('keeps what waits, in order, once each, until it is answered anywhere', () => {
    let pending = withRequests([], [ask(1), ask(2, 's2'), ask(1), { jsonrpc: '2.0', method: 'turn/started', params: {} }]);
    expect(pending.map((p) => p.id)).toEqual([1, 2]);
    expect(forThread([...pending], 's2').map((p) => p.id)).toEqual([2]);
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

describe("a question's choice", () => {
  it('has a badge for the recommendation at the end of its label', () => {
    for (const [label, shown] of [
      ['Red (Recommended)', 'Red'],
      ['Red (recommended) ', 'Red'],
      ['Red', null],
      ['The (Recommended) one', null],
      ['(Recommended)', null],
    ] as const) {
      expect(recommendation(label), label).toEqual({ label: shown ?? label, recommended: shown !== null });
    }
  });
});

describe('an approval', () => {
  type Params = Parameters<typeof approvalQuestion>[0];
  const asks = (extra: Partial<Params>) =>
    approvalQuestion({ threadId: 's1', turnId: 't1', itemId: 'c1', tool: 'Bash', detail: 'x', effect: 'destructive', allowForSession: false, ...extra } as Params);
  const labels = (extra: Partial<Params>) => asks(extra).answers.map((answer) => answer.label);
  const reading = (tone: 'warning' | 'clear', extra = {}) => ({ lines: [{ tone, text: 'x' }], steps: ['x'], yes: 'Yes, run it', ...extra });

  it("asks the model's question, or says what it is about", () => {
    expect(asks({ command: 'git push', question: 'Push it?', reason: 'The sandbox blocks SSH' })).toMatchObject({ question: 'Push it?', why: 'The sandbox blocks SSH' });
    expect(asks({ command: 'git push', outsideSandbox: true }).question).toBe('Run this outside the sandbox?');
    expect(asks({ command: 'rm -f a' }).question).toBe('Run this command?');
    expect(asks({ tool: 'Edit', detail: 'Edit file: a' }).question).toBe('Edit file: a');
  });

  it('asks about a scheduled job in words, with its instructions under them', () => {
    const detail = 'Schedule “Watch”: Every hour, in this thread\nLook at the build.\nSay if it fails.';
    expect(asks({ tool: 'ScheduleJob', detail })).toMatchObject({
      question: 'Schedule “Watch”: Every hour, in this thread?',
      why: 'Look at the build.\nSay if it fails.',
      marked: 0,
    });
    expect(labels({ tool: 'ScheduleJob', detail })).toEqual(['Yes', 'No']);
  });

  it('marks no answer where Koda found a danger, and names the delete', () => {
    expect(asks({ command: 'diskutil list', reading: reading('clear') }).marked).toBe(0);
    const danger = asks({ command: 'rm -rf a', reading: reading('warning', { yes: 'Yes, delete' }) });
    expect(danger.marked).toBe(-1);
    expect(danger.answers.map((answer) => answer.label)).toEqual(['Yes, delete', 'No']);
  });

  it('offers to leave out sudo first, as feedback', () => {
    const [first] = asks({ command: 'ls; sudo true', reading: reading('warning', { leaveOut: 'sudo' }) }).answers;
    expect(first.label).toBe('Leave out sudo');
    expect(first.response).toEqual({ decision: { declineWithFeedback: { feedback: expect.stringContaining('sudo') } } });
  });

  it('says what a yes that lasts covers, and where', () => {
    const { answers } = asks({
      command: 'git commit -m x && git push',
      allowForSession: true,
      sessionCommands: ['git commit …', 'git push'],
      repository: '/Users/me/repo/koda',
    });
    expect(answers.map((answer) => answer.label)).toEqual(['Yes', "Yes, and don't ask again this thread", "Yes, and don't ask again in koda", 'No']);
    expect(answers[1].description).toBe('For `git commit …` and `git push`. A forced push still asks');
    expect(answers[2].response).toEqual({ decision: 'acceptForRepository' });
    expect(labels({ tool: 'Edit', allowForSession: true, grantRoot: '/notes' })).toHaveLength(3);
    expect(asks({ tool: 'Edit', allowForSession: true, grantRoot: '/notes' }).answers[1].description).toContain('`/notes`');
  });

  it('asks about a host for the thread or for good', () => {
    const host = {
      allowForSession: true,
      networkApprovalContext: { host: 'github.com', protocol: 'https' as const },
      proposedNetworkPolicyAmendments: [
        { host: 'github.com', action: 'allow' as const },
        { host: 'github.com', action: 'deny' as const },
      ],
    };
    const { question, answers } = asks(host);
    expect(question).toContain('github.com');
    expect(answers.map((answer) => answer.response)).toEqual([
      { decision: 'acceptForSession' },
      { decision: { applyNetworkPolicyAmendment: { networkPolicyAmendment: { host: 'github.com', action: 'allow' } } } },
      { decision: 'decline' },
    ]);
    expect(labels({ ...host, proposedNetworkPolicyAmendments: [] })).toEqual(['Yes, for this thread', 'No']);
  });
});

describe('the commands allowed in a repository', () => {
  it('lists them and forgets one, and the table with the last', async () => {
    let commands: Record<string, string[]> | null = { '/r/b': ['make'], '/r/a.b': ['git push', 'git commit *'] };
    const deps = {
      request: async (method: string, params: unknown) => {
        if (method === 'config/read') return { config: { sandbox: { commands } } };
        const [edit] = (params as { edits: Array<{ keyPath: string; value: typeof commands }> }).edits;
        expect(edit.keyPath).toBe('sandbox.commands');
        commands = edit.value;
        return {};
      },
    };
    expect((await readAllowedCommands(deps)).map((one) => one.command)).toEqual(['git commit *', 'git push', 'make']);
    await removeAllowedCommand(deps, { repository: '/r/a.b', command: 'git push' });
    expect(commands).toEqual({ '/r/b': ['make'], '/r/a.b': ['git commit *'] });
    await removeAllowedCommand(deps, { repository: '/r/b', command: 'make' });
    expect(await removeAllowedCommand(deps, { repository: '/r/a.b', command: 'git commit *' })).toEqual([]);
    expect(commands).toBeNull();
    await expect(removeAllowedCommand(deps, 'git push')).rejects.toThrow(/refused/);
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
    expect(answerRefusal(approval(false), { decision: 'acceptForSession' })).toMatch(/for the thread/);
    expect(answerRefusal(approval(true), { decision: 'acceptForRepository' })).toMatch(/for the repository/);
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

  it('lets a changed message through only where one is asked about', () => {
    const message = { method: 'item/toolCall/requestApproval', params: { threadMessage: {} } };
    const changed = (text: unknown, request?: unknown) => ({ decision: { acceptWithMessage: { text, request } } });
    expect(answerRefusal(message, changed('Shorter.', 'pass it on'))).toBeNull();
    expect(answerRefusal(message, changed('Shorter.'))).toBeNull();
    expect(answerRefusal(message, changed(5))).toMatch(/text/);
    expect(answerRefusal(approval(true), changed('Shorter.'))).toMatch(/no message/);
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

describe('a message to another thread', () => {
  const message: ThreadMessageRequest = {
    fromThreadName: 'Paper',
    toThreadName: 'Earlier rain alerts',
    toProjectId: 'p',
    toProjectName: 'Weather app',
    toOtherProject: true,
    canReadSender: false,
    model: 'claude-opus-5-6',
    modelProvider: 'anthropic',
    localModel: false,
    mode: 'auto',
    text: 'Phones warn earlier.',
  };

  it('is asked about with where it goes and what reads it there', () => {
    const cases: Array<[Partial<ThreadMessageRequest>, string, string, string]> = [
      [
        {},
        'Send this to Weather app?',
        'Starts a new thread there, “Earlier rain alerts”, on Opus 5.6 (Anthropic’s servers), in Auto',
        'The rest of this conversation. Weather app can’t open it.',
      ],
      [
        { toThreadId: 't', localModel: true, mode: 'plan', canReadSender: true },
        'Send this to Weather app?',
        'Goes to the thread “Earlier rain alerts”, on Opus 5.6 (a local model), in Plan',
        'The rest of this conversation. Weather app can open it.',
      ],
      [
        { toThreadId: 't', toProjectName: null },
        'Send this to a thread outside this project?',
        'Goes to the thread “Earlier rain alerts”, on Opus 5.6 (Anthropic’s servers), in Auto',
        'The rest of this conversation. That thread can’t open it.',
      ],
      [
        { toOtherProject: false, canReadSender: true },
        'Start the thread “Earlier rain alerts”?',
        'Starts a new thread, on Opus 5.6 (Anthropic’s servers), in Auto',
        'The rest of this conversation. That thread can open it.',
      ],
    ];
    for (const [change, question, where, stays] of cases) {
      expect(messageQuestion({ ...message, ...change }, 'Opus 5.6')).toEqual({ question, where, stays });
    }
  });
});

describe('Something private', () => {
  it('is asked about with what it is, what reads it, and how long a yes lasts', () => {
    const file = { path: '/Users/x/notes/Family/Trip letter.pdf', kind: 'file' as const };
    const request = { paths: [file], reason: 'It has the date.', model: 'claude-opus-5-6', modelProvider: 'anthropic', localModel: false };
    const one = folderQuestion(request, 'Opus 5.6');
    expect(one.question).toBe('Let this thread read a closed file?');
    expect(one.goes).toBe('Goes to Opus 5.6, on Anthropic’s servers');
    expect(one.answers.map((a) => [a.label, a.lasts, a.decision])).toEqual([
      ['Open it once', 'until this answer is done', 'accept'],
      ['Open it for this thread', 'until you close it', 'acceptForSession'],
      ['Keep it closed', null, 'decline'],
    ]);
    const two = folderQuestion({ ...request, paths: [file, { ...file, path: '/b' }], localModel: true }, 'Qwen');
    expect(two.question).toBe('Let this thread read 2 closed files?');
    expect(two.goes).toBe('Goes to Qwen, a local model');
    expect(two.answers[2].label).toBe('Keep them closed');
    expect(folderQuestion({ ...request, paths: [{ ...file, kind: 'folder' }] }, 'Opus').question).toBe('Let this thread read a closed folder?');
  });
});

describe('Esc at an MCP server\'s request', () => {
  it('declines a page and cancels a form, as Codex and the TUI do', () => {
    expect(elicitationEscape({ url: 'https://auth.example.com/connect' })).toEqual({ action: 'decline' });
    expect(elicitationEscape({ url: null })).toEqual({ action: 'cancel' });
  });
});
