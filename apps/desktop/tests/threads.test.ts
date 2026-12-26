// The thread list's state, from the server's answers and notifications.
import { describe, expect, it } from 'vitest';
import type { Thread } from '../src/protocol/types.gen';
import { byFolder, EMPTY, folderName, listed, listedPage, statusLabel, title, withMessages, withPage, withThread } from '../src/renderer/threads';

function thread(id: string, extra: Partial<Thread> = {}): Thread {
  return { id, createdAt: 1, updatedAt: 1, ephemeral: false, preview: '', turns: [], ...extra } as Thread;
}
const note = (method: string, params: object) => ({ jsonrpc: '2.0' as const, method, params });

describe('thread list', () => {
  it('lists what a person started, as thread/list does', () => {
    expect(listed(thread('a', { source: 'cli' }))).toBe(true);
    expect(listed(thread('a', { source: 'appServer' }))).toBe(true);
    expect(listed(thread('a'))).toBe(true);
    expect(listed(thread('a', { source: 'exec' }))).toBe(false);
    expect(listed(thread('a', { source: 'subAgent' }))).toBe(false);
    expect(listed(thread('a', { parentThreadId: 'p' }))).toBe(false);
    expect(listed(thread('a', { ephemeral: true }))).toBe(false);
  });

  it('groups by folder, the most recently active folder and thread first', () => {
    const state = withPage(
      EMPTY,
      {
        data: [
          thread('a1', { cwd: '/work/a', updatedAt: 10 }),
          thread('b1', { cwd: '/work/b', updatedAt: 30 }),
          thread('a2', { cwd: '/work/a', updatedAt: 20 }),
          thread('old', { updatedAt: 5 }),
        ],
        nextCursor: 'c1',
      },
      true,
    );
    expect(byFolder(state).map((g) => [g.folder, g.threads.map((s) => s.id)])).toEqual([
      ['/work/b', ['b1']],
      ['/work/a', ['a2', 'a1']],
      [null, ['old']],
    ]);
    expect(state.nextCursor).toBe('c1');
    // A next page adds; a fresh one replaces.
    const more = withPage(state, { data: [thread('c', { cwd: '/c' })], nextCursor: null }, false);
    expect([...more.byId.keys()]).toContain('a1');
    expect(more.nextCursor).toBeNull();
    expect([...withPage(state, { data: [], nextCursor: null }, true).byId.keys()]).toEqual([]);
  });

  it('follows threads other clients start, rename, run and delete', () => {
    let state = withPage(EMPTY, { data: [thread('a', { cwd: '/a', updatedAt: 1 })] }, true);
    state = withMessages(state, [
      note('thread/started', { thread: thread('b', { cwd: '/b', updatedAt: 2, source: 'cli' }) }),
      note('thread/started', { thread: thread('x', { source: 'exec' }) }),
      note('thread/name/updated', { threadId: 'a', threadName: 'Fix the parser' }),
      note('thread/status/changed', { threadId: 'a', status: { type: 'active', activeFlags: [] } }),
    ], 100);
    expect([...state.byId.keys()].sort()).toEqual(['a', 'b']);
    expect(state.byId.get('a')).toMatchObject({ name: 'Fix the parser', updatedAt: 100 });
    expect(statusLabel(state.byId.get('a')!.status)).toBe('working');
    // Activity moves the folder to the top.
    expect(byFolder(state)[0].folder).toBe('/a');
    state = withMessages(state, [note('thread/deleted', { threadId: 'b' })]);
    expect([...state.byId.keys()]).toEqual(['a']);
  });

  it("names a thread by its first prompt until the server names it", () => {
    let state = withPage(EMPTY, { data: [thread('a')] }, true);
    const turn = { id: 't', status: 'inProgress', items: [{ type: 'userMessage', id: 'u', content: [{ type: 'text', text: 'Fix the parser' }] }] };
    state = withMessages(state, [note('turn/started', { threadId: 'a', turn })]);
    expect(title(state.byId.get('a')!)).toBe('Fix the parser');
    // Or from the prompt's own item, when the turn's start doesn't carry it.
    let other = withPage(EMPTY, { data: [thread('b')] }, true);
    other = withMessages(other, [note('item/started', { threadId: 'b', turnId: 't', item: turn.items[0] })]);
    expect(title(other.byId.get('b')!)).toBe('Fix the parser');
    state = withMessages(state, [note('thread/name/updated', { threadId: 'a', threadName: 'Parser fix' })]);
    expect(title(state.byId.get('a')!)).toBe('Parser fix');
  });

  it('puts an archived thread away, and lists one brought back', () => {
    let state = withPage(EMPTY, { data: [thread('a', { cwd: '/a' }), thread('b', { cwd: '/b' })] }, true);
    state = withMessages(state, [note('thread/archived', { threadId: 'a' })]);
    expect([...state.byId.keys()]).toEqual(['b']);
    // `thread/unarchived` names the thread only: the app reads it, then lists it.
    expect(withMessages(state, [note('thread/unarchived', { threadId: 'a' })])).toBe(state);
    state = withThread(state, thread('a', { cwd: '/a', name: 'Back again' }));
    expect(title(state.byId.get('a')!)).toBe('Back again');
    // A sub-agent's thread comes back with its parent, and isn't listed.
    expect(withThread(state, thread('child', { parentThreadId: 'a' }))).toBe(state);
  });

  it('shows the Archived list what the thread list would show', () => {
    const page = { data: [thread('a', { name: 'Kept' }), thread('x', { source: 'exec' as const }), thread('b')] };
    expect(listedPage(page).map((s) => s.id)).toEqual(['a', 'b']);
  });

  it('leaves the state alone for other messages', () => {
    const state = withPage(EMPTY, { data: [thread('a')] }, true);
    expect(withMessages(state, [note('turn/started', {}), note('thread/deleted', { threadId: 'zz' })])).toBe(state);
  });

  it('says what a thread is doing and what it is called', () => {
    expect(statusLabel(null)).toBe('');
    expect(statusLabel({ type: 'notLoaded' })).toBe('');
    expect(statusLabel({ type: 'idle' })).toBe('open');
    expect(statusLabel({ type: 'active', activeFlags: ['waitingOnApproval'] })).toBe('needs you');
    expect(title({ name: 'Named', preview: 'first' })).toBe('Named');
    expect(title({ name: null, preview: 'first prompt' })).toBe('first prompt');
    expect(title({})).toBe('New thread');
    expect(folderName('/Users/me/repo/koda')).toBe('koda');
    expect(folderName(null)).toBe('No folder');
  });
});
