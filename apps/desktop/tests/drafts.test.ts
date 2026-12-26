// Threads' prompt boxes, kept while they're off screen: each thread's draft
// and queue are its own, a queue goes to its own thread when that thread's
// turn ends off screen, and a deleted or archived thread's box goes.
import { describe, expect, it } from 'vitest';
import type { Turn, UserInput } from '../src/protocol/types.gen';
import type { RpcMessage } from '../src/renderer/bridge';
import { draftOf, dropDraft, EMPTY_DRAFT, editDraft, heldLabel, hearForDrafts, type QueueDeps, queuedId, showDraft, withBack } from '../src/renderer/drafts';

const text = (t: string): UserInput[] => [{ type: 'text', text: t, textElements: [] } as unknown as UserInput];
const idle = (threadId: string): RpcMessage => ({ jsonrpc: '2.0', method: 'thread/status/changed', params: { threadId, status: { type: 'idle' } } });

function queue(threadId: string, ...prompts: string[]) {
  editDraft(threadId, (d) => ({ ...d, queued: [...d.queued, ...prompts.map((p) => ({ id: queuedId(), text: p, input: text(p) }))] }));
}

/** A server whose threads' last turns end as `ended` says; what was started is kept. */
function server(ended: Record<string, Turn['status']>, refuse = false) {
  const started: Array<{ threadId: string; input: UserInput[] }> = [];
  const deps: QueueDeps = {
    turns: async (threadId) => [{ id: 't1', status: ended[threadId] ?? 'completed', items: [] } as unknown as Turn],
    start: async (threadId, input) => {
      if (refuse) throw new Error('thread not open');
      started.push({ threadId, input });
      return {};
    },
    read: async () => '',
  };
  return { deps, started };
}

const settled = () => new Promise((resolve) => setTimeout(resolve, 0));

describe('kept prompt boxes', () => {
  it('keeps each thread’s draft, attachments and queue apart, and none for a box left empty', () => {
    editDraft('a', (d) => ({ ...d, text: 'half typed', attachments: [{ path: '/tmp/x.png', name: 'x.png', kind: 'image' }] }));
    queue('a', 'then run the tests');
    editDraft('b', (d) => ({ ...d, text: 'other' }));
    expect(draftOf('a').text).toBe('half typed');
    expect(draftOf('a').attachments.map((a) => a.name)).toEqual(['x.png']);
    expect(draftOf('a').queued.map((q) => q.text)).toEqual(['then run the tests']);
    expect(draftOf('b')).toMatchObject({ text: 'other', queued: [] });
    editDraft('b', (d) => ({ ...d, text: '' }));
    expect(draftOf('b')).toBe(draftOf('never'));
    dropDraft('a');
  });

  it('sends a queued prompt, with what it held, to its own thread when that thread’s turn completes off screen', async () => {
    queue('a', 'then run the tests', 'and commit');
    queue('b', 'b only');
    const { deps, started } = server({});
    hearForDrafts([idle('a')], deps);
    await settled();
    expect(started).toEqual([{ threadId: 'a', input: text('then run the tests') }]);
    expect(draftOf('a').queued.map((q) => q.text)).toEqual(['and commit']);
    expect(draftOf('b').queued.map((q) => q.text)).toEqual(['b only']);
    dropDraft('a');
    dropDraft('b');
  });

  it('sends a queued prompt’s comments ahead of it, on the lines they are on by then', async () => {
    const at = { path: 'a.txt', before: 'a line to follow\n', lines: [1, 1] as const, now: [1, 1] as const, quote: 'a line to follow' };
    editDraft('a', (d) => ({ ...d, queued: [{ id: queuedId(), text: 'go', input: text('go'), comments: [{ ...at, id: 'c', note: 'Why?' }] }] }));
    const { deps, started } = server({});
    hearForDrafts([idle('a')], { ...deps, read: async (id, path) => (id === 'a' && path === 'a.txt' ? 'new\na line to follow\n' : '') });
    await settled();
    expect(started.map((s) => s.input.map((p) => (p as { text: string }).text))).toEqual([['a.txt:2\n> a line to follow', 'Why?', 'go']]);
  });

  it('leaves a thread on screen to its prompt box', async () => {
    queue('a', 'later');
    const shown = showDraft('a');
    const { deps, started } = server({});
    hearForDrafts([idle('a')], deps);
    await settled();
    expect(started).toEqual([]);
    shown();
    hearForDrafts([idle('a')], deps);
    await settled();
    expect(started.map((s) => s.threadId)).toEqual(['a']);
  });

  it('gives the queue back to the box when the turn was stopped, and keeps it with why when it can’t start', async () => {
    editDraft('a', (d) => ({ ...d, text: 'typed' }));
    queue('a', 'later');
    hearForDrafts([idle('a')], server({ a: 'interrupted' }).deps);
    await settled();
    expect(draftOf('a')).toMatchObject({ text: 'later\n\ntyped', queued: [] });
    dropDraft('a');

    queue('a', 'later');
    hearForDrafts([idle('a')], server({}, true).deps);
    await settled();
    expect(draftOf('a').queued.map((q) => q.text)).toEqual(['later']);
    expect(draftOf('a').error).toBe('thread not open');
    dropDraft('a');
  });

  it('puts messages back in front of the draft, each with what was attached to it, a file twice as one', () => {
    const file = (path: string) => ({ path, name: path.slice(1), kind: 'file' as const });
    const mention = (relative: string) => ({ relative, path: `/${relative}` });
    const draft = { ...EMPTY_DRAFT, text: 'typed', attachments: [file('/a'), file('/c')], mentions: [mention('m')] };
    const back = withBack(draft, [
      { text: 'one', attachments: [file('/a')], mentions: [mention('n')] },
      { text: '', attachments: [file('/b')] },
      { text: 'three' },
    ]);
    expect(back.text).toBe('one\n\nthree\n\ntyped');
    expect(back.attachments.map((a) => a.path)).toEqual(['/a', '/b', '/c']);
    expect(back.mentions.map((m) => m.relative)).toEqual(['n', 'm']);
    expect(withBack(draft, [])).toBe(draft);
  });

  it('calls a waiting message by its text, or by what is attached when it has none', () => {
    const attachments = [{ path: '/a.png', name: 'a.png', kind: 'image' as const }];
    expect(heldLabel({ text: 'see', attachments })).toBe('see');
    expect(heldLabel({ text: '', attachments })).toBe('a.png');
  });

  it('drops a deleted or archived thread’s box', () => {
    for (const method of ['thread/deleted', 'thread/archived']) {
      editDraft('gone', (d) => ({ ...d, text: 'draft' }));
      queue('gone', 'queued');
      hearForDrafts([{ jsonrpc: '2.0', method, params: { threadId: 'gone' } }], server({}).deps);
      expect(draftOf('gone').queued, method).toEqual([]);
      expect(draftOf('gone').text, method).toBe('');
    }
  });
});
