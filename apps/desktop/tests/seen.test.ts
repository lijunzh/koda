// What the user has seen of each session: the dot in the list and the "New"
// line in the conversation (`seen.ts`).
import { describe, expect, it } from 'vitest';
import { firstNewRow, lastSeen, repliedSince, SeenStore } from '../src/renderer/seen';
import type { ListedSession } from '../src/renderer/sessions';
import type { TurnView } from '../src/renderer/transcript';

function storage() {
  const kept = new Map<string, string>();
  return { getItem: (key: string) => kept.get(key) ?? null, setItem: (key: string, value: string) => void kept.set(key, value) };
}
const status = (sessionId: string, type: 'active' | 'idle' | 'notLoaded') => ({
  jsonrpc: '2.0' as const,
  method: 'session/status/changed',
  params: { sessionId, status: type === 'active' ? { type, activeFlags: [] } : { type } },
});
const row = (id: string, updatedAt: number, active = false): ListedSession => ({
  id,
  name: id,
  preview: '',
  cwd: null,
  updatedAt,
  status: active ? { type: 'active', activeFlags: [] } : null,
});

describe('the dot on a session', () => {
  it('comes when a turn ends out of sight, and goes when the session is looked at', () => {
    const store = new SeenStore(storage());
    store.setViewing(['a']);
    store.hear([status('a', 'active'), status('b', 'active')]);
    store.hear([status('a', 'idle'), status('b', 'idle')]);
    expect([...store.unreadNow()]).toEqual(['b']);
    store.setViewing(['b']);
    expect([...store.unreadNow()]).toEqual([]);
    // Left, the server puts the session away: nothing new in that.
    store.setViewing([]);
    store.hear([status('b', 'notLoaded')]);
    expect([...store.unreadNow()]).toEqual([]);
  });

  it('comes for a session on screen while another app has the keyboard, until the window has it again', () => {
    const store = new SeenStore(storage());
    store.setViewing(['a']);
    store.setLooking(false);
    store.hear([status('a', 'active'), status('a', 'idle')]);
    expect([...store.unreadNow()]).toEqual(['a']);
    store.setLooking(true);
    expect([...store.unreadNow()]).toEqual([]);
  });

  it('holds over a restart, for a session written since it was last seen', () => {
    const kept = storage();
    let now = 100;
    const before = new SeenStore(kept, () => now);
    before.setViewing(['a', 'b', 'c']);
    before.setLooking(false);
    now = 500;
    const after = new SeenStore(kept, () => now);
    // `c` still runs; `never` was not opened here, so nobody left it.
    after.hearList([row('a', 200), row('b', 101), row('c', 300, true), row('never', 400)]);
    expect([...after.unreadNow()]).toEqual(['a']);
    after.hear([status('c', 'idle')]);
    expect([...after.unreadNow()].sort()).toEqual(['a', 'c']);
    after.hear([{ jsonrpc: '2.0', method: 'session/deleted', params: { sessionId: 'a' } }]);
    expect([...after.unreadNow()]).toEqual(['c']);
  });

  it('forgets that a session ran when the list says it no longer does', () => {
    let now = 100;
    const store = new SeenStore(storage(), () => now);
    store.hear([status('a', 'active')]);
    // It ended while the connection was away, and was looked at since.
    now = 200;
    store.hearList([row('a', 150)]);
    store.setViewing(['a']);
    store.setViewing([]);
    store.hear([status('a', 'notLoaded')]);
    expect([...store.unreadNow()]).toEqual([]);
  });

  it('starts afresh from storage it cannot read', () => {
    for (const text of ['{', '[]', '{"a":null}', '{"a":{"at":"x"}}']) {
      expect(new SeenStore({ getItem: () => text, setItem: () => {} }).itemOf('a'), text).toBeNull();
    }
  });
});

const user = (id: string) => ({ type: 'userMessage', id, content: [{ type: 'text', text: id }] });
const said = (id: string) => ({ type: 'agentMessage', id, text: id, completedAtMs: 1 });
const ran = (id: string) => ({ type: 'toolCall', id, tool: 'Bash', title: id, status: 'completed', arguments: {}, completedAtMs: 1 });
const turn = (id: string, items: object[]) => ({ id, status: 'completed', startedAt: 1, items }) as unknown as TurnView;

describe('the "New" line', () => {
  const turns = [turn('t1', [user('u1'), said('m1')]), turn('t2', [user('u2'), ran('c1'), ran('c2'), said('m2')])];

  it('is for a reply, not for steps alone', () => {
    expect(repliedSince(turns, 'c1')).toBe(true);
    expect(repliedSince([turns[0], turn('t2', [user('u2'), ran('c1'), ran('c2')])], 'c1')).toBe(false);
    expect(repliedSince(turns, 'm2')).toBe(false);
    expect(repliedSince(turns, 'gone')).toBe(false);
  });

  it('takes a reply still being written as not seen', () => {
    const half = { type: 'agentMessage', id: 'm3', text: 'Half' };
    const running = { ...turn('t3', [user('u3'), ran('c3'), half]), status: 'inProgress' } as TurnView;
    expect(lastSeen([...turns, running])).toBe('c3');
    expect(lastSeen(turns)).toBe('m2');
    expect(lastSeen([])).toBeNull();
  });

  it('goes above the first row that is all new', () => {
    // Under the user's own prompt.
    expect(firstNewRow(turns, 'normal', 'm1')).toBe('lookups-c1');
    // Seen in the middle of a row of steps: under that row, in every view.
    expect(firstNewRow(turns, 'normal', 'c1')).toBe('m2');
    expect(firstNewRow(turns, 'verbose', 'c1')).toBe('c2');
    expect(firstNewRow(turns, 'normal', 'm2')).toBeNull();
    expect(firstNewRow(turns, 'normal', 'gone')).toBeNull();
  });
});
