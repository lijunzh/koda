// What the sidebar and a project's page say of its threads.
import { describe, expect, it } from 'vitest';
import type { Project } from '../src/protocol/types.gen';
import { looksOf, NEW_LOOKS } from '../src/renderer/ProjectIcon';
import { ago, besidePage, groupOf, markOf, moveBefore, placed, plain, threadsIn } from '../src/renderer/projects';
import { byFolder, EMPTY, type ListedThread, withMessages, withPage, withThreads } from '../src/renderer/threads';

const thread = (id: string, extra: object = {}) => ({ id, createdAt: 1, updatedAt: 1, cwd: '/w', ephemeral: false, preview: '', turns: [], ...extra }) as never;
const note = (method: string, params: object) => ({ jsonrpc: '2.0' as const, method, params });
const active = (...activeFlags: string[]) => ({ type: 'active', activeFlags });
const line = (needsUser: boolean) => ({ text: 'Start?', needsUser });

describe('a project’s threads', () => {
  it('are grouped by what they need', () => {
    for (const [status, summary, group] of [
      [active('waitingOnApproval'), null, 'needsYou'],
      [active('waitingOnUserInput'), line(true), 'needsYou'],
      // It asked before the turn that runs now.
      [active(), line(true), 'working'],
      [{ type: 'idle' }, line(true), 'needsYou'],
      [{ type: 'notLoaded' }, line(true), 'needsYou'],
      [{ type: 'idle' }, line(false), 'idle'],
      [null, null, 'idle'],
    ] as const) {
      expect(groupOf({ status, summary } as unknown as ListedThread), JSON.stringify([status, summary])).toBe(group);
    }
  });

  it('follow the server, and leave the folders', () => {
    let state = withPage(EMPTY, { data: [thread('a', { projectId: 'p', updatedAt: 1 }), thread('b')] }, true);
    state = withThreads(state, [thread('c', { projectId: 'p', updatedAt: 3 }), thread('x', { projectId: 'p', source: 'subAgent' })]);
    expect(threadsIn(state, 'p').map((t) => t.id)).toEqual(['c', 'a']);
    expect(byFolder(state, (t) => !t.projectId).flatMap((g) => g.threads.map((t) => t.id))).toEqual(['b']);
    state = withMessages(state, [
      note('thread/project/updated', { threadId: 'b', projectId: 'p' }),
      note('thread/project/updated', { threadId: 'a', projectId: null }),
      note('thread/summary/updated', { threadId: 'b', summary: line(true) }),
    ]);
    expect(threadsIn(state, 'p').map((t) => t.id)).toEqual(['c', 'b']);
    expect(markOf(threadsIn(state, 'p'), new Set(['c']))).toEqual({ needs: 1, working: false, unread: true });
    state = withMessages(state, [note('thread/summary/updated', { threadId: 'b', summary: null })]);
    expect(markOf(threadsIn(state, 'p'), new Set())).toEqual({ needs: 0, working: false, unread: false });
  });
});

it('opens a picked thread beside the page, or where the last one was', () => {
  const pane = (key: number, from?: number) => ({ key, from });
  for (const [panes, where] of [
    [[pane(1)], { pane: 0, beside: true }],
    [[pane(2), pane(1)], { pane: 1, beside: true }],
    [[pane(1), pane(2), pane(3, 1)], { pane: 2, beside: false }],
    // Four are open: the next one gives way, or the one before.
    [[pane(1), pane(2), pane(3), pane(4)], { pane: 1, beside: false }],
    [[pane(2), pane(3), pane(4), pane(1)], { pane: 2, beside: false }],
    // The page was closed meanwhile.
    [[pane(2), pane(3)], null],
  ] as const) {
    expect(besidePage(panes, 1, 4), JSON.stringify(panes)).toEqual(where);
  }
});

it('says how long ago in as little room as a row has', () => {
  const now = 1_000_000;
  for (const [secs, text] of [[-5, 'now'], [59, 'now'], [60, '1m'], [3599, '59m'], [3600, '1h'], [86_399, '23h'], [86_400, '1d'], [900_000, '10d']] as const) {
    expect(ago(now - secs, now), String(secs)).toBe(text);
  }
});

it('shows a line of Markdown as plain text', () => {
  for (const [markdown, text] of [
    ['**The map** opens in `0.8 s`.', 'The map opens in 0.8 s.'],
    ['See [the plan](docs/plan.md) first', 'See the plan first'],
    ['## Done', 'Done'],
    ['- one', 'one'],
    ['2 * 3 * 4 in snake_case_name', '2 * 3 * 4 in snake_case_name'],
  ]) {
    expect(plain(markdown)).toBe(text);
  }
});

it('moves a project one place', () => {
  const projects = ['a', 'b', 'c'].map((id) => ({ id })) as Project[];
  expect([-1, 1].map((step) => moveBefore(projects, 'a', step as 1))).toEqual([undefined, 'c']);
  expect([-1, 1].map((step) => moveBefore(projects, 'b', step as 1))).toEqual(['a', null]);
  expect([-1, 1].map((step) => moveBefore(projects, 'c', step as 1))).toEqual(['b', undefined]);
});

it('puts a dragged project where it was dropped', () => {
  const projects = ['a', 'b', 'c'].map((id) => ({ id })) as Project[];
  for (const [id, before, order] of [
    ['c', 'a', 'cab'],
    ['a', 'c', 'bac'],
    ['a', null, 'bca'],
    // Removed by another client meanwhile.
    ['a', 'gone', 'abc'],
    ['gone', 'a', 'abc'],
  ] as const) {
    expect(placed(projects, id, before).map((p) => p.id).join(''), `${id} before ${before}`).toBe(order);
  }
});

it('shows a look it doesn’t know as a new project’s', () => {
  expect(looksOf({ metadata: { icon: 'leaf', color: 'green' } })).toEqual({ icon: 'leaf', color: 'green' });
  expect(looksOf({ metadata: { icon: 'constructor', color: 'pink' } })).toEqual(NEW_LOOKS);
  expect(looksOf({ metadata: {} })).toEqual(NEW_LOOKS);
});
