// The transcript: turns from the server's events, and the rows the window
// shows, by the TUI's folding rules and in its words.
import { describe, expect, it } from 'vitest';
import type { Thread } from '../src/protocol/types.gen';
import {
  commandOutput,
  commandStartedAt,
  fromThread,
  goalHeldText,
  goalVerdictText,
  lastGoalCheck,
  lookupLabel,
  loopGuardText,
  nextStep,
  overRead,
  plain,
  promptOf,
  proposedPlan,
  rewindChoices,
  rewindTarget,
  rewoundText,
  type Row,
  shownOutput,
  statusLine,
  turnRows,
  type TurnView,
  typedPrompt,
  runningAgents,
  withEvents,
  workedFor,
} from '../src/renderer/transcript';
import { INIT_PROMPT } from '../src/protocol/commands.gen';

const S = 's1';
const ev = (method: string, params: object) => ({ jsonrpc: '2.0' as const, method, params: { threadId: S, ...params } });

let n = 0;
const id = () => `i${++n}`;
const user = (text: string) => ({ type: 'userMessage', id: id(), content: [{ type: 'text', text }] });
const say = (text: string, phase?: string) => ({ type: 'agentMessage', id: id(), text, ...(phase ? { phase } : {}) });
const think = (text: string, ms?: number) => ({
  type: 'reasoning',
  id: id(),
  text,
  ...(ms !== undefined ? { startedAtMs: 1000, completedAtMs: 1000 + ms } : {}),
});
const call = (tool: string, extra: object = {}) => ({
  type: 'toolCall',
  id: id(),
  tool,
  status: 'completed',
  effect: 'readOnly',
  arguments: {},
  ...extra,
});
const bash = (command: string, actions: object[], extra: object = {}) =>
  call('Bash', { arguments: { command }, commandActions: actions, ...extra });

function turn(items: object[], extra: Partial<TurnView> = {}): TurnView {
  return { id: 't1', status: 'completed', startedAt: 0, durationMs: 125_000, error: null, items: items as TurnView['items'], ...extra };
}
const kinds = (rows: Row[]) => rows.map((r) => (r.kind === 'lookups' ? `${r.kind}:${r.label}` : r.kind));

describe('rows', () => {
  it('keeps messages that reached a turn as one apart, whatever came with the first', () => {
    const file = { type: 'mention', name: 'notes.md', path: '/p/notes.md' };
    const text = (t: string) => ({ type: 'text', text: t });
    const item = { type: 'userMessage', id: id(), content: [text('Read this'), file, text('and run the tests')] };
    expect(turnRows(turn([item]), 'normal')[0]).toMatchObject({ kind: 'user', text: 'Read this\n\nand run the tests', attached: [{ name: 'notes.md' }] });
  });

  it('sets a message from another thread apart from a prompt, and says where one went', () => {
    const message = {
      type: 'threadMessage', fromThreadId: 'a', fromThreadName: 'Paper', fromProjectName: 'Reading club',
      text: 'Phones warn earlier.', request: 'Pass it on.', files: ['/notes/Phones.md'], sentAt: 5,
    };
    const got = { type: 'userMessage', id: id(), content: [message] };
    const sentMessage = { threadId: 'b', threadName: 'Alerts', projectName: 'Weather app', started: true };
    const call = { type: 'toolCall', id: id(), tool: 'StartThread', arguments: {}, status: 'completed', output: '', sentMessage };
    const answer = { type: 'agentMessage', id: id(), text: 'Passed on.' };
    const rows = turnRows(turn([got, call, answer]), 'normal');
    expect(rows).toMatchObject([
      { kind: 'received', fromId: 'a', from: 'Paper', project: 'Reading club', request: 'Pass it on.', text: 'Phones warn earlier.', files: ['/notes/Phones.md'] },
      { kind: 'message', text: 'Passed on.' },
      { kind: 'sent', sent: sentMessage },
    ]);
    expect(turnRows(turn([got]), 'verbose')).toMatchObject([{ kind: 'received', text: 'Phones warn earlier.' }]);
  });

  it('says what a compaction did, or why it changed nothing', () => {
    const compaction = (status: string, reason: string | null, summaryTokens: number | null = null) => ({
      type: 'contextCompaction', id: id(), trigger: 'auto', status, contextPercent: null,
      messagesRemoved: 14, summaryTokens, reason,
    });
    for (const [item, text] of [
      [compaction('inProgress', null), 'Compacting the conversation…'],
      [compaction('completed', null, 90), 'Context compacted'],
      [
        { ...compaction('completed', null, 90), messagesUncovered: 5 },
        'Context compacted. The oldest 5 messages didn’t fit: the summary was written without them',
      ],
      [compaction('completed', null), 'Dropped 14 older messages without a summary'],
      [compaction('failed', 'declined'), 'Compact failed: declined'],
      [compaction('skipped', 'too_short'), 'Not compacting: there is too little to summarize yet.'],
      [compaction('skipped', 'pending_tool_calls'), 'Not compacting: tool calls are still pending.'],
      [
        compaction('skipped', 'history_too_large'),
        'Not compacting: the history is too large for this model to summarize. Switch to a model with a larger context window, or start a new thread.',
      ],
      [compaction('skipped', 'something_new'), 'Not compacting: something_new'],
    ] as const) {
      for (const view of ['normal', 'verbose'] as const) {
        expect(turnRows(turn([item]), view)).toMatchObject([{ kind: 'compaction', text }]);
      }
    }
  });

  it('says a failed /compact, or one after an overflow, once, by its turn\'s error', () => {
    for (const trigger of ['manual', 'overflow']) {
      const failed = {
        type: 'contextCompaction', id: id(), trigger, status: 'failed', contextPercent: null,
        messagesRemoved: null, summaryTokens: null, reason: 'declined',
      };
      for (const view of ['normal', 'verbose'] as const) {
        const rows = turnRows(turn([failed], { status: 'failed', error: 'Compact failed: declined' }), view);
        const said = rows.filter((r) => 'text' in r && r.text === 'Compact failed: declined');
        expect(said, `${trigger} ${view}`).toHaveLength(1);
      }
    }
  });

  it('folds tool work between two messages into one row, counted as Claude Code words it', () => {
    const rows = turnRows(
      turn(
        [
          user('look'),
          call('Read', { arguments: { file_path: '/a/Cargo.toml' } }),
          bash('cat a.rs && rg GUI', [
            { type: 'read', command: 'cat a.rs', name: 'a.rs', path: 'a.rs' },
            { type: 'search', command: 'rg GUI', query: 'GUI' },
          ]),
          bash('ls src', [{ type: 'listFiles', command: 'ls src', path: 'src' }]),
          bash('make', [{ type: 'unknown', command: 'make' }], { effect: 'localMutation' }),
          say('Done.'),
        ],
        { status: 'interrupted' },
      ),
      'normal',
    );
    // `make` can't be read as a lookup: it counts as a command, in the same row.
    expect(kinds(rows)).toEqual(['user', 'lookups:Read 2 files, searched 1 pattern, listed 1 directory, ran 1 command', 'message', 'note']);
  });

  it('folds a command by what it does, whatever its effect, as Codex does', () => {
    const ls = bash('ls', [{ type: 'listFiles', command: 'ls', path: '.' }], { effect: 'localMutation' });
    const make = bash('make', [{ type: 'unknown', command: 'make' }], { effect: 'localMutation' });
    // Stored before 0.8.0: a read-only command the host couldn't read is a command in the row.
    const legacy = bash('jq . a.json', [], { effect: 'readOnly' });
    const rows = turnRows(turn([user('a'), ls, legacy, make], { status: 'interrupted' }), 'normal');
    expect(kinds(rows)).toEqual(['user', 'lookups:Listed 1 directory, ran 2 commands', 'note']);
  });

  it('ends a row at anything said; an edit stays in the row with the lookups around it', () => {
    const rows = turnRows(
      turn(
        [
          user('go'),
          call('Read'),
          call('Read'),
          say('A progress note', 'commentary'),
          call('Read'),
          call('Edit', { effect: 'localMutation', changes: [] }),
          call('Read'),
        ],
        { status: 'interrupted' },
      ),
      'normal',
    );
    expect(kinds(rows)).toEqual(['user', 'lookups:Read 2 files', 'message', 'lookups:Read 2 files, edited 1 file', 'note']);
  });

  it("shows thinking in the Thinking view only, where it came; in Normal it doesn't split lookups", () => {
    const items = [user('go'), think('first', 2000), call('Read'), think('between', 1000), call('Read'), say('Done.')];
    expect(kinds(turnRows(turn(items), 'normal'))).toEqual(['user', 'lookups:Read 2 files', 'message']);
    const thinking = turnRows(turn(items), 'thinking');
    expect(kinds(thinking)).toEqual(['user', 'thought', 'lookups:Read 1 file', 'thought', 'lookups:Read 1 file', 'message']);
    expect(thinking[1]).toMatchObject({ text: 'first', ms: 2000 });
  });

  it("keeps a finished turn's steps, as Claude Code does", () => {
    const rows = turnRows(turn([user('fix it'), call('Read'), say('Looking', 'commentary'), call('Edit', { effect: 'localMutation' }), say('Fixed.', 'final_answer')]), 'normal');
    expect(kinds(rows)).toEqual(['user', 'lookups:Read 1 file', 'message', 'lookups:Edited 1 file', 'message']);
  });

  it('says a row is running, and counts failures', () => {
    const rows = turnRows(
      turn([user('go'), call('Read', { status: 'failed' }), call('Read', { status: 'inProgress' })], { status: 'inProgress' }),
      'normal',
    );
    const group = rows[1] as Extract<Row, { kind: 'lookups' }>;
    expect(group.label).toBe('Reading 2 files…');
    expect(group.failed).toBe(1);
  });

  it("shows a review as a marker with the reviewer's calls under it, then its Code review card in place of the reply", () => {
    const entered = { type: 'enteredReviewMode', id: id(), review: 'current changes' };
    const exited = { type: 'exitedReviewMode', id: id(), review: 'Looks fine.' };
    const items = [
      user('/review'),
      entered,
      call('Read', { arguments: { file_path: '/a/lib.rs' }, parentItemId: entered.id }),
      exited,
      say('Looks fine.'),
    ];
    const rows = turnRows(turn(items), 'normal');
    expect(kinds(rows)).toEqual(['user', 'compaction', 'lookups:Read 1 file', 'review']);
    const marker = rows[1] as Extract<Row, { kind: 'compaction' }>;
    expect(marker.text).toBe('Code review: current changes');
    expect(rows[3]).toEqual({ kind: 'review', key: exited.id, text: 'Looks fine.', hint: 'current changes' });
    expect(kinds(turnRows(turn(items), 'verbose'))).toEqual(['user', 'compaction', 'tool', 'review']);
    // The reply hides while it streams the review's words, and shows once it says more.
    expect(kinds(turnRows(turn([...items.slice(0, 4), say('Looks')]), 'normal')).at(-1)).toBe('review');
    expect(kinds(turnRows(turn([...items.slice(0, 4), say('Something else.')]), 'normal')).at(-1)).toBe('message');
  });

  it('shows every item in the Verbose view', () => {
    const rows = turnRows(turn([user('a'), think('t'), call('Read'), call('Read'), say('b')]), 'verbose');
    expect(kinds(rows)).toEqual(['user', 'thought', 'tool', 'tool', 'message']);
  });

  it("keeps a sub-agent's calls under its own", () => {
    const parent = call('InvokeAgent', { effect: 'localMutation', arguments: { agent_name: 'explore' } });
    const child = { ...call('Read'), parentItemId: parent.id };
    const rows = turnRows(turn([user('a'), parent, child], { status: 'interrupted' }), 'normal');
    expect(kinds(rows)).toEqual(['user', 'lookups:Used 1 tool', 'note']);
    const row = rows[1] as Extract<Row, { kind: 'lookups' }>;
    expect(row.children[parent.id]).toHaveLength(1);
    // Verbose shows the call itself, with them under it.
    const verbose = turnRows(turn([user('a'), parent, child], { status: 'interrupted' }), 'verbose');
    expect((verbose[1] as Extract<Row, { kind: 'tool' }>).children).toHaveLength(1);
  });

  it('says a turn failed, with its error', () => {
    const rows = turnRows(turn([user('a')], { status: 'failed', error: 'rate limited' }), 'normal');
    expect(rows.at(-1)).toMatchObject({ kind: 'note', tone: 'error', text: 'rate limited' });
  });

  it('words durations and labels as the TUI does', () => {
    expect(workedFor(400)).toBe('<1s');
    expect(workedFor(12_300)).toBe('12s');
    expect(workedFor(184_000)).toBe('3m 4s');
    expect(workedFor(3_723_000)).toBe('1h 2m 3s');
    expect(lookupLabel({ read: 1, search: 2, list: 0, command: 0 }, false)).toBe('Read 1 file, searched 2 patterns');
    expect(lookupLabel({ read: 0, search: 0, list: 2, command: 1 }, true)).toBe('Listing 2 directories, running 1 command…');
  });
});

describe('events', () => {
  const thread = { id: S, turns: [] } as unknown as Thread;

  it('names the command a turn is on, in the words the model gave it, with its start', () => {
    const run = (args: object) => call('Bash', { status: 'inProgress', startedAtMs: 20, arguments: args });
    const on = (item: object) => turn([item], { status: 'inProgress' });
    const named = on(run({ command: 'cargo test', description: ' Run the\n whole test suite ' }));
    expect(statusLine(named)).toBe('Run the whole test suite');
    expect(commandStartedAt(named)).toBe(20);
    expect(statusLine(on(run({ command: 'cargo test' })))).toBe('Running a command');
    expect(commandStartedAt(on(call('Read', { status: 'inProgress', startedAtMs: 20 })))).toBeNull();
  });

  it('names a command alone in its row by what it does, and counts several', () => {
    const named = (description: string, extra: object = {}) => call('Bash', { arguments: { command: 'x', description }, ...extra });
    const label = (...calls: object[]) => turnRows(turn(calls), 'normal').map((row) => row.kind === 'lookups' && row.label);
    expect(label(named('Run the full test suite'))).toEqual(['Run the full test suite']);
    expect(label(named('Run the full test suite', { status: 'inProgress' }))).toEqual(['Run the full test suite…']);
    expect(label(named('Run the tests'), named('Check the types'))).toEqual(['Ran 2 commands']);
  });

  it('gives a command moved to the background a row of its own', () => {
    const said = 'Command did not complete within its 600s timeout (the most a foreground command gets; 900s was asked for) and was moved to the background, where it goes on.\n  PID:     7';
    const moved = (output: string, args: object = { description: 'Run all tests' }) =>
      call('Bash', { effect: 'localMutation', output, arguments: args });
    const printed = moved(`${said}\n\nIts output so far:\n\n--- stdout (1 lines) ---\nhalf way`);
    const rows = turnRows(turn([bash('make', []), printed, bash('ls', [])]), 'normal');
    expect(rows.map((row) => row.kind === 'lookups' && row.label)).toEqual([
      'Ran 1 command',
      'Run all tests · moved to the background after 10m',
      'Ran 1 command',
    ]);
    expect(turnRows(turn([moved(said.replace('600s', '90s'), {})]), 'normal')).toMatchObject([
      { label: 'A command · moved to the background after 1m 30s' },
    ]);
    // Opened, it shows what the command printed, not what the model was told.
    expect(shownOutput(printed as never, true)).toMatchObject({ lines: [{ text: 'half way' }], exitCode: null });
    expect(shownOutput(moved(said) as never, true).lines).toEqual([]);
  });

  it('streams a turn from its start to its end', () => {
    let state = fromThread(thread);
    const t = { id: 't1', status: 'inProgress', items: [] };
    state = withEvents(state, [
      ev('turn/started', { turn: t }),
      ev('item/started', { turnId: 't1', item: { type: 'agentMessage', id: 'm1', text: '' }, startedAtMs: 10 }),
      ev('item/agentMessage/delta', { turnId: 't1', itemId: 'm1', delta: 'Hel' }),
      ev('item/agentMessage/delta', { turnId: 't1', itemId: 'm1', delta: 'lo' }),
      ev('item/started', { turnId: 't1', item: call('Bash', { id: 'c1', status: 'inProgress' }), startedAtMs: 20 }),
      ev('item/toolCall/outputDelta', { turnId: 't1', itemId: 'c1', stream: 'stdout', delta: 'line 1\n' }),
      ev('item/toolCall/outputDelta', { turnId: 't1', itemId: 'c1', stream: 'stdout', delta: 'line 2\n' }),
    ]);
    const items = state.turns[0].items;
    expect(items[0]).toMatchObject({ text: 'Hello', startedAtMs: 10 });
    expect(items[1]).toMatchObject({ liveOutput: 'line 1\nline 2\n' });
    expect(statusLine(state.turns[0])).toBe('Running a command');

    state = withEvents(state, [
      ev('item/completed', { turnId: 't1', item: call('Bash', { id: 'c1', output: 'Exit code: 0 | stdout: 2 lines' }), completedAtMs: 90 }),
      ev('turn/completed', { turn: { ...t, status: 'completed', durationMs: 100, items: [] } }),
    ]);
    expect(state.turns[0].status).toBe('completed');
    expect(state.turns[0].items[1]).toMatchObject({ startedAtMs: 20, completedAtMs: 90 });
    expect(state.turns[0].items).toHaveLength(2);
  });

  it("lays what came during a running sub-agent's read over it, its text so far said once", () => {
    // The read: its turn so far, a reply still being written.
    const read = fromThread({
      id: S,
      turns: [{ id: 't1', status: 'inProgress', items: [{ type: 'agentMessage', id: 'm1', text: 'Hello' }] }],
    } as unknown as Thread);
    const state = overRead(read, [
      // Came while the read was on its way: possibly in its text already.
      ev('item/agentMessage/delta', { turnId: 't1', itemId: 'm1', delta: 'lo' }),
      // An item the read hadn't seen yet streams as usual.
      ev('item/started', { turnId: 't1', item: { type: 'agentMessage', id: 'm2', text: '' }, startedAtMs: 10 }),
      ev('item/agentMessage/delta', { turnId: 't1', itemId: 'm2', delta: 'Next' }),
    ]);
    expect(state.turns[0].items.map((i) => ('text' in i ? i.text : ''))).toEqual(['Hello', 'Next']);
    const done = withEvents(state, [ev('item/completed', { turnId: 't1', item: { type: 'agentMessage', id: 'm1', text: 'Hello there' }, completedAtMs: 20 })]);
    expect(done.turns[0].items[0]).toMatchObject({ text: 'Hello there' });
  });

  it("ignores other threads' events, and keeps a turn joined in the middle", () => {
    const state = fromThread(thread);
    expect(withEvents(state, [{ jsonrpc: '2.0', method: 'turn/started', params: { threadId: 'other', turn: {} } }])).toBe(state);
    const joined = withEvents(state, [ev('item/agentMessage/delta', { turnId: 't9', itemId: 'm', delta: 'x' })]);
    expect(joined.turns[0]).toMatchObject({ id: 't9', status: 'inProgress' });
  });
  it("shows a blocking sub-agent's calls, from its own thread's turn, under the call that started it", () => {
    let state = fromThread(thread);
    const t = { id: 't1', status: 'inProgress', items: [] };
    const agent = call('InvokeAgent', { id: 'call-1', status: 'inProgress', arguments: { agent_name: 'explore', prompt: 'look' } });
    // The sub-agent's thread, whose turn has the call's id.
    const child = (method: string, params: object) => ({ jsonrpc: '2.0' as const, method, params: { threadId: 'child', ...params } });
    state = withEvents(state, [
      ev('turn/started', { turn: t }),
      ev('item/started', { turnId: 't1', item: agent, startedAtMs: 10 }),
      child('turn/started', { turn: { id: 'call-1', status: 'inProgress', items: [] } }),
      child('item/started', { turnId: 'call-1', item: call('Read', { id: 'r1', status: 'inProgress' }), startedAtMs: 20 }),
      child('item/completed', { turnId: 'call-1', item: call('Read', { id: 'r1' }), completedAtMs: 30 }),
      child('item/started', { turnId: 'call-1', item: say('found it'), startedAtMs: 31 }),
      // Another thread's turn that is no call here is left alone.
      child('item/started', { turnId: 'elsewhere', item: call('Read', { id: 'r9' }), startedAtMs: 40 }),
    ]);
    expect(state.turns).toHaveLength(1);
    const items = state.turns[0].items;
    expect(items.map((i) => i.id)).toEqual(['call-1', 'r1', expect.any(String)]);
    expect(items[1]).toMatchObject({ parentItemId: 'call-1', startedAtMs: 20, completedAtMs: 30 });
    // The call's sub-agent's thread, for Background tasks and its pane.
    expect(state.agentThreads).toEqual({ 'call-1': 'child' });
    expect(runningAgents(state)).toEqual([{ call: expect.objectContaining({ id: 'call-1' }), threadId: 'child' }]);
    const rows = turnRows(state.turns[0], 'verbose');
    expect(kinds(rows)).toEqual(['tool']);
    expect((rows[0] as Extract<Row, { kind: 'tool' }>).children.map((c) => c.id)).toEqual(['r1']);
  });
});

describe('tool output', () => {
  it("reads what a command printed from the shell tool's result", () => {
    const out = commandOutput(
      'Exit code: 1 | stdout: 2 lines | stderr: 1 lines\n\n--- stdout (2 lines) ---\nok\nmore\n\n--- stderr (1 lines) ---\nboom\n',
    );
    expect(out).toEqual({
      code: 1,
      lines: [
        { text: 'ok', stderr: false },
        { text: 'more', stderr: false },
        { text: 'boom', stderr: true },
      ],
    });
    expect(commandOutput('Timed out')).toBeNull();
  });

  it('folds to the first lines, and the last ones too when the call failed', () => {
    const lines = Array.from({ length: 20 }, (_, i) => `l${i}`).join('\n');
    const ok = shownOutput(call('Grep', { output: lines }) as never, false);
    expect(ok.lines.map((l) => l.text)).toEqual(['l0', 'l1', 'l2', 'l3', 'l4']);
    expect(ok.hidden).toBe(15);
    const failed = shownOutput(call('Grep', { output: lines, status: 'failed' }) as never, false);
    expect(failed.lines.map((l) => l.text)).toEqual(['l0', 'l1', 'l2', 'l3', 'l4', 'l15', 'l16', 'l17', 'l18', 'l19']);
    expect(shownOutput(call('Grep', { output: lines }) as never, true).lines).toHaveLength(20);
    // A read's content waits to be opened; its length is on the marker.
    expect(shownOutput(call('Read', { output: lines }) as never, false)).toMatchObject({ lines: [], hidden: 20 });
  });

  it('shows text, not terminal escapes', () => {
    expect(plain('\x1b[31mred\x1b[0m and \x1b]8;;http://x\x07link\x1b]8;;\x07')).toBe('red and link');
  });
});

describe('the next-step box', () => {
  const wrapUp = (args: object, extra: object = {}) => call('WrapUp', { arguments: args, ...extra });
  const asked = { recap: 'Built it.', ask: 'Merge it?', answers: ['Yes, merge', ' Not yet ', 'Third'] };

  it("comes from the last turn's WrapUp, once the turn completed, with at most two answers", () => {
    expect(nextStep([turn([user('go'), wrapUp(asked), say('Done.')])])).toEqual({
      turnId: 't1',
      recap: 'Built it.',
      ask: 'Merge it?',
      answers: ['Yes, merge', 'Not yet'],
    });
    expect(nextStep([turn([user('go'), wrapUp(asked)], { status: 'inProgress' })])).toBeNull();
    expect(nextStep([turn([user('go'), wrapUp(asked)], { status: 'interrupted' })])).toBeNull();
    // Only the last turn's, and none for a sub-agent's call or a failed one.
    expect(nextStep([turn([wrapUp(asked)]), turn([user('next'), say('ok')], { id: 't2' })])).toBeNull();
    expect(nextStep([turn([wrapUp(asked, { parentItemId: 'a1' })])])).toBeNull();
    expect(nextStep([turn([wrapUp(asked, { status: 'failed' })])])).toBeNull();
  });

  it('is not drawn for a recap alone, as Claude draws none', () => {
    expect(nextStep([turn([wrapUp({ recap: 'Done.' })])])).toBeNull();
    expect(nextStep([turn([wrapUp({ recap: 'Done.', ask: 'Go?', answers: [] })])])).toBeNull();
  });

  it("isn't a row of work, except in Verbose", () => {
    const t = turn([user('go'), call('Read', { arguments: { file_path: '/a/x' } }), wrapUp(asked), say('Done.')]);
    expect(kinds(turnRows(t, 'normal'))).toEqual(['user', 'lookups:Read 1 file', 'message']);
    expect(turnRows(t, 'verbose').some((r) => r.kind === 'tool' && r.call.tool === 'WrapUp')).toBe(true);
  });
});

describe('what the server says about the thread', () => {
  const started = (turnId: string) =>
    ev('turn/started', { turn: { id: turnId, status: 'inProgress', items: [] } });
  const completed = (turnId: string, status = 'completed', error?: string) =>
    ev('turn/completed', { turn: { id: turnId, status, items: [], ...(error ? { error: { message: error } } : {}) } });
  const empty = () => ({ threadId: S, turns: [] });

  it("shows a retry, the loop guard and the goal's check where they came, in the TUI's words", () => {
    const read = call('Read');
    const grep = call('Grep');
    let state = withEvents(empty(), [
      started('t1'),
      ev('item/started', { turnId: 't1', item: read, startedAtMs: 1 }),
      ev('error', { turnId: 't1', error: { message: 'Rate limited; retrying in 2s' }, willRetry: true }),
      ev('item/started', { turnId: 't1', item: grep, startedAtMs: 2 }),
      ev('turn/loopGuard', { turnId: 't1', action: 'feedback', detail: 'Grep called 3 times' }),
      ev('thread/goal/judged', { turnId: 't1', verdict: 'notYet', reason: 'tests fail' }),
    ]);
    state = withEvents(state, [completed('t1')]);
    const rows = turnRows(state.turns[0], 'normal');
    expect(rows.map((r) => (r.kind === 'note' ? `${r.tone}:${r.text}` : r.kind))).toEqual([
      'lookups',
      'warn:Rate limited; retrying in 2s',
      'lookups',
      `warn:${loopGuardText('feedback', 'Grep called 3 times')}`,
      'info:Goal check: not met yet.',
    ]);
    // The check's reason shows in Verbose, as Claude Code shows it behind Ctrl+O.
    const verbose = turnRows(state.turns[0], 'verbose').filter((r) => r.kind === 'note');
    expect(verbose.at(-1)).toMatchObject({ text: 'Goal check: not met yet. tests fail' });
    expect(lastGoalCheck(state)).toMatchObject({ text: goalVerdictText('notYet'), detail: 'tests fail' });
    expect(loopGuardText('feedback', 'x')).toBe('Loop detected: x. Asking the model to change course.');
  });

  it("says once the error that ended a turn", () => {
    const state = withEvents(empty(), [
      started('t1'),
      ev('error', { turnId: 't1', error: { message: 'Provider returned a server error' }, willRetry: false }),
      completed('t1', 'failed', 'Provider returned a server error'),
    ]);
    const notes = turnRows(state.turns[0], 'normal').filter((r) => r.kind === 'note');
    expect(notes.map((r) => r.kind === 'note' && r.tone)).toEqual(['error']);
  });

  it('keeps notices when the turn is sent again, and a held goal says how it goes on', () => {
    const state = withEvents(empty(), [
      started('t1'),
      ev('thread/goal/held', { turnId: 't1', turns: 3 }),
      completed('t1'),
    ]);
    expect(state.turns[0].notices?.map((n) => n.text)).toEqual([goalHeldText(3)]);
    expect(goalHeldText(3)).toContain('/goal resume');
  });

  it('puts a warning between turns after the turn before it, and one during a turn in that turn', () => {
    let state = withEvents(empty(), [started('t1'), completed('t1')]);
    state = withEvents(state, [ev('warning', { message: 'Assumed a 32K window' })]);
    expect(state.notices).toMatchObject([{ text: 'Assumed a 32K window', afterTurns: 1, tone: 'warn' }]);
    state = withEvents(state, [started('t2'), ev('warning', { message: 'Slow reply' })]);
    expect(state.notices).toHaveLength(1);
    expect(state.turns[1].notices?.map((n) => n.text)).toEqual(['Slow reply']);
  });

  it("follows the thread's MCP servers' startup, and leaves another thread's alone", () => {
    const state = withEvents(empty(), [
      ev('mcpServer/startupStatus/updated', { name: 'docs', status: 'failed', error: 'spawn ENOENT' }),
      { jsonrpc: '2.0' as const, method: 'warning', params: { threadId: 'other', message: 'not this one' } },
    ]);
    expect(state.mcp).toEqual({ docs: { status: 'failed', error: 'spawn ENOENT' } });
    expect(state.notices).toBeUndefined();
  });
});

describe('rewind', () => {
  const t = (id: string, prompt: string): TurnView => ({ ...turn([user(prompt), say('ok')]), id });
  const turns = [t('a', 'first'), t('b', 'second'), t('c', 'third')];

  it('takes the last turn, or the last N, as the TUI does', () => {
    expect(rewindTarget(turns, '')).toMatchObject({ id: 'c' });
    expect(rewindTarget(turns, '2')).toMatchObject({ id: 'b' });
    expect(rewindTarget(turns, '4')).toBe('This thread has 3 turns; nothing to rewind that far.');
    expect(rewindTarget(turns, 'x')).toMatch(/^Usage: \/rewind \[N\]/);
    expect(rewindTarget(turns, '101')).toMatch(/^Usage/);
  });

  it('lists the turns your prompts started since the last compaction, newest first, as the TUI does', () => {
    const goal: TurnView = { ...turn([say('goal work'), user('added while it ran')]), id: 'g' };
    const blank: TurnView = { ...turn([user('   '), say('ok')]), id: 'z' };
    const review: TurnView = {
      ...turn([{ type: 'enteredReviewMode', id: id(), review: 'current changes' }, user('look it over')]),
      id: 'r',
    };
    const compaction = (status: string) => ({ type: 'contextCompaction', id: id(), trigger: 'threshold', status });
    const compacted: TurnView = { ...turn([user('compacted'), compaction('completed')]), id: 'k' };
    const failed: TurnView = { ...turn([user('tried'), compaction('failed')]), id: 'f' };
    expect(rewindChoices([t('o', 'before it'), compacted, failed]).map((c) => c.turn.id)).toEqual(['f']);
    const listed = rewindChoices([...turns, goal, blank, review, t('d', 'fourth')]);
    expect(listed.map(({ turn, prompt, after }) => [turn.id, prompt, after])).toEqual([
      ['d', 'fourth', 0],
      ['c', 'third', 4],
      ['b', 'second', 5],
      ['a', 'first', 6],
    ]);
  });

  it("lists /init as typed, not the prompt Koda sent for it", () => {
    const turn = t('i', INIT_PROMPT.trimEnd());
    expect(rewindChoices([turn]).map((c) => c.prompt)).toEqual(['/init']);
    expect(typedPrompt(turn)).toBe('/init');
  });

  it("gives back the turn's prompt, and says what went in the TUI's words", () => {
    expect(promptOf(turns[1])).toBe('second');
    expect(rewoundText(1)).toBe('Took the last turn out of the conversation. Files they changed are as they were.');
    expect(rewoundText(2)).toBe('Took the last 2 turns out of the conversation. Files they changed are as they were.');
  });
});

describe('proposed plan', () => {
  it("is the last completed turn's <proposed_plan>, while no turn has followed", () => {
    const planned = turn([user('/plan fix it'), say('Here it is.\n\n<proposed_plan>\n1. Read\n2. Fix\n</proposed_plan>')]);
    expect(proposedPlan([planned])).toEqual({ turnId: planned.id, text: '1. Read\n2. Fix' });
    expect(proposedPlan([planned, turn([user('go on'), say('Done.')])])).toBeNull();
    expect(proposedPlan([{ ...planned, status: 'inProgress' }])).toBeNull();
    expect(proposedPlan([turn([say('<proposed_plan>\n</proposed_plan>')])])).toBeNull();
  });
});
