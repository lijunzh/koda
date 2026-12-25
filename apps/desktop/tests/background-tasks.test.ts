// Background tasks as Claude Code's pane groups them: what left the list
// finished, ending as the server or this window said, newest first; a
// non-zero exit or a signal reads "Failed".
import { describe, expect, it, vi } from 'vitest';

// The store is kept by the server's notifications: nothing here asks.
const calls = vi.hoisted(() => [] as string[]);
vi.mock('../src/renderer/bridge', () => ({
  call: (method: string) => {
    calls.push(method);
    return new Promise(() => {});
  },
}));

import {
  applyMessages,
  clearFinished,
  endLabel,
  failed,
  type FinishedTask,
  homeShort,
  modeLabel,
  openRowsOf,
  outputNote,
  replaced,
  rowKey,
  runningTasks,
  showTask,
  stopTask,
  type Task,
  tasksOf,
  update,
  updateBlocking,
} from '../src/renderer/BackgroundTasks';
import { addEntries } from '../src/renderer/SidePanel';

const task = (id: string, startedAt = 0): Task => ({ id, title: id, kind: 'command', detail: id, startedAt });

describe('background tasks', () => {
  it("lists blocking sub-agents with the server's list, each finishing when its call does", () => {
    const s = 'session-blocking';
    const agent = (id: string, sessionId: string | null): Task => ({
      id,
      title: `explore: ${id}`,
      kind: 'agent',
      detail: id,
      agentName: 'explore',
      startedAt: 1000,
      sessionId,
      blocking: true,
    });
    update(s, [task('cmd', 500)], new Map(), 1000);
    updateBlocking(s, [agent('call-1', null)], 2000);
    expect(tasksOf(s).running.map((t) => t.id)).toEqual(['call-1', 'cmd']);
    // Its session, once its turn there has started; the same list otherwise.
    updateBlocking(s, [agent('call-1', 'child')], 3000);
    expect(tasksOf(s).running[0].sessionId).toBe('child');
    const before = tasksOf(s);
    updateBlocking(s, [agent('call-1', 'child')], 3500);
    expect(tasksOf(s)).toBe(before);
    // The server's list doesn't drop it, nor it the server's.
    update(s, [task('cmd', 500)], new Map(), 4000);
    expect(tasksOf(s).running.map((t) => t.id)).toEqual(['call-1', 'cmd']);
    updateBlocking(s, [], 11_000);
    expect(tasksOf(s).running.map((t) => t.id)).toEqual(['cmd']);
    expect(tasksOf(s).finished.map((t) => [t.id, endLabel(t)])).toEqual([['call-1', '10s']]);
  });

  it("names a background agent's session and the mode its next call runs in", () => {
    const [agent] = runningTasks({
      data: [],
      agents: [{ agentId: 'a1', agentName: 'task', prompt: 'Do it', startedAt: 5, sessionId: 'child', mode: 'plan' }],
    });
    expect(agent).toMatchObject({ kind: 'agent', sessionId: 'child', mode: 'plan' });
    expect(modeLabel(agent.mode!)).toBe('Plan');
    expect(modeLabel('auto')).toBe('Auto');
  });

  it("names a command by the model's description, else its first line", () => {
    const command = { processId: '7', command: '\n cargo fmt\ncargo test', cwd: '/p', osPid: 7, startedAt: 5 };
    const [named, unnamed] = runningTasks({ data: [{ ...command, description: 'Run the tests' }, command] });
    expect(named).toMatchObject({ title: 'Run the tests', detail: command.command, cwd: '/p' });
    expect(unnamed.title).toBe('cargo fmt');
  });

  it('opens the row of a task picked in the Activity panel, in its session alone', () => {
    const picked = task('7', 5);
    showTask('session-picked', picked);
    showTask('session-picked', null);
    expect([...openRowsOf('session-picked')]).toEqual([rowKey(picked)]);
    expect([...openRowsOf('session-other')]).toEqual([]);
  });

  it('keeps a task apart from a later one with the same process id', () => {
    const [first, later] = [task('7', 5), task('7', 900)];
    expect(rowKey(first)).not.toBe(rowKey(later));
    const tasks = { running: [later], finished: [{ ...first, endedAt: 10, ending: { kind: 'done' as const } }] };
    expect([replaced(first, tasks), replaced(later, tasks)]).toEqual([true, false]);
  });

  it('shortens a home folder', () => {
    for (const [path, shown] of [
      ['/Users/ana/repo/koda', '~/repo/koda'],
      ['/home/ana', '~'],
      ['/tmp/home/ana', '/tmp/home/ana'],
      ['/Users/Shared/x', '/Users/Shared/x'],
    ]) {
      expect(homeShort(path), path).toBe(shown);
    }
  });

  it('takes no ending of an earlier task for a later one with its process id', () => {
    const s = 'session-reused';
    const command = (startedAt: number) => ({ processId: '7', command: 'x', cwd: '/p', osPid: 7, startedAt });
    const changed = (data: object[]) => ({
      jsonrpc: '2.0' as const,
      method: 'session/backgroundTerminals/changed',
      params: { sessionId: s, data, waiting: false },
    });
    applyMessages(s, [changed([command(5)])], 10);
    stopTask(s, tasksOf(s).running[0]);
    // Stopped and its id taken by another between two lists: both are kept.
    applyMessages(s, [changed([command(900)])], 1000);
    expect(tasksOf(s).finished.map((t) => [t.startedAt, endLabel(t)])).toEqual([[5, 'Stopped']]);
    applyMessages(s, [changed([])], 61_000);
    expect(tasksOf(s).finished.map((t) => t.startedAt)).toEqual([900, 5]);
    expect(endLabel(tasksOf(s).finished[0])).toBe('1m 0s');
  });

  it('keeps an agent that goes on with a new prompt as one running task', () => {
    const s = 'session-resumed';
    const agent = (startedAt: number): Task => ({ ...task('a1', startedAt), kind: 'agent' });
    update(s, [agent(5)], new Map(), 10);
    update(s, [agent(900)], new Map(), 1000);
    expect(tasksOf(s).running.map((t) => t.startedAt)).toEqual([900]);
    expect(tasksOf(s).finished).toEqual([]);
  });

  it('says why there is no output to show', () => {
    const none = { output: '', truncated: false };
    expect(outputNote(null, false, true)).toBe('Reading…');
    // The server started again since: what the command printed went with it.
    expect(outputNote(null, true, false)).toBe("Koda doesn't have its output any more.");
    expect(outputNote({ truncated: false }, false, true)).toContain('Koda kept no output');
    expect(outputNote(none, false, true)).toBe('Nothing printed yet.');
    expect(outputNote(none, false, false)).toBe('It printed nothing.');
  });

  it('moves what left the list to Finished, with how it ended', () => {
    const s = 'session-a';
    update(s, [task('a', 1000), task('b', 2000), task('c', 3000)], new Map(), 4000);
    expect(tasksOf(s).running.map((t) => t.id)).toEqual(['a', 'b', 'c']);
    const endings = new Map<string, FinishedTask['ending']>([
      ['b', { kind: 'exit', code: 2 }],
      ['c', { kind: 'stopped' }],
    ]);
    update(s, [task('a', 1000)], endings, 13_000);
    expect(tasksOf(s).finished.map((t) => [t.id, endLabel(t)])).toEqual([
      ['b', 'Failed'],
      ['c', 'Stopped'],
    ]);
    // Gone without an exit the server reported: it ran its time.
    update(s, [], endings, 21_000);
    expect(tasksOf(s).finished.map((t) => [t.id, endLabel(t)])[0]).toEqual(['a', '20s']);
    // Another session's trash leaves these; this one's clears them.
    clearFinished('other');
    expect(tasksOf(s).finished).toHaveLength(3);
    clearFinished(s);
    expect(tasksOf(s)).toEqual({ running: [], finished: [] });
  });

  it('labels a finished task as Claude does', () => {
    const base = { ...task('x', 0), endedAt: 10_000 };
    expect(endLabel({ ...base, ending: { kind: 'exit', code: 0 } })).toBe('10s');
    expect(endLabel({ ...base, ending: { kind: 'exit', code: 3 } })).toBe('Failed');
    expect(endLabel({ ...base, ending: { kind: 'exit', code: null } })).toBe('Failed');
    expect(failed({ ...base, ending: { kind: 'stopped' } })).toBe(false);
    expect(endLabel({ ...base, ending: { kind: 'stopped' } })).toBe('Stopped');
    expect(endLabel({ ...base, ending: { kind: 'done' } })).toBe('10s');
  });

  it("follows the server's notifications, asking nothing", () => {
    const s = 'session-notified';
    calls.length = 0;
    const changed = (agents: object[], data: object[] = []) => ({
      jsonrpc: '2.0' as const,
      method: 'session/backgroundTerminals/changed',
      params: { sessionId: s, data, waiting: agents.length > 0, agents },
    });
    const agent = (id: string) => ({ agentId: id, agentName: 'task', prompt: id, startedAt: 1000, mode: 'auto' });
    const command = { processId: '7', command: 'npm test', cwd: '/p', osPid: 7, startedAt: 1000 };
    applyMessages(s, [changed([agent('a-ok'), agent('a-bad'), agent('a-stop')], [command])], 2000);
    expect(tasksOf(s).running.map((t) => t.id)).toEqual(['7', 'a-ok', 'a-bad', 'a-stop']);
    // Another session's say nothing of this one's.
    applyMessages(s, [{ ...changed([]), params: { sessionId: 'other', data: [], waiting: false } }], 3000);
    expect(tasksOf(s).running).toHaveLength(4);
    const ended = (agentId: string, status: string) => ({
      jsonrpc: '2.0' as const,
      method: 'session/backgroundTerminals/agentEnded',
      params: { sessionId: s, agentId, agentName: 'task', status },
    });
    applyMessages(
      s,
      [
        ended('a-ok', 'completed'),
        ended('a-bad', 'failed'),
        ended('a-stop', 'stopped'),
        { jsonrpc: '2.0', method: 'session/backgroundTerminals/exited', params: { sessionId: s, turnId: 't', data: [{ processId: '7', command: 'npm test', exitCode: 1 }] } },
        changed([]),
      ],
      11_000,
    );
    expect(tasksOf(s).running).toEqual([]);
    expect(Object.fromEntries(tasksOf(s).finished.map((t) => [t.id, endLabel(t)]))).toEqual({
      '7': 'Failed',
      'a-ok': '10s',
      'a-bad': 'Failed',
      'a-stop': 'Stopped',
    });
    expect(calls).toEqual([]);
  });

  it("takes a command's exit that comes after the list dropped it", () => {
    // The exit is sent with the turn that tells the model, which can trail
    // the server's look at its list.
    const s = 'session-late-exit';
    const changed = (data: object[]) => ({
      jsonrpc: '2.0' as const,
      method: 'session/backgroundTerminals/changed',
      params: { sessionId: s, data, waiting: false, agents: [] },
    });
    const exited = (processId: string, exitCode?: number) => ({
      jsonrpc: '2.0' as const,
      method: 'session/backgroundTerminals/exited',
      params: { sessionId: s, turnId: 't', data: [{ processId, command: processId, ...(exitCode === undefined ? {} : { exitCode }) }] },
    });
    const command = (processId: string) => ({ processId, command: processId, cwd: '/p', osPid: 1, startedAt: 1000 });
    applyMessages(s, [changed([command('fails'), command('signal'), command('passes'), command('stopped')])], 1000);
    stopTask(s, tasksOf(s).running[3]);
    applyMessages(s, [changed([])], 3000);
    expect(tasksOf(s).finished.map((t) => [t.id, endLabel(t)])).toEqual([
      ['fails', '2s'],
      ['signal', '2s'],
      ['passes', '2s'],
      ['stopped', 'Stopped'],
    ]);
    applyMessages(s, [exited('fails', 3), exited('signal'), exited('passes', 0), exited('stopped', 1)], 4000);
    expect(tasksOf(s).finished.map((t) => [t.id, endLabel(t)])).toEqual([
      ['fails', 'Failed'],
      ['signal', 'Failed'],
      ['passes', '2s'],
      ['stopped', 'Stopped'],
    ]);
  });

  it("reads commands and agents from the server's list", () => {
    const tasks = runningTasks({
      data: [{ command: 'npm test', cwd: '/p', osPid: 1, processId: '1', startedAt: 5 }],
      agents: [{ agentId: 'ag', agentName: 'explore', prompt: 'Find the retries\nand more', startedAt: 6 }],
    } as never);
    expect(tasks.map((t) => [t.title, t.kind])).toEqual([
      ['npm test', 'command'],
      ['explore: Find the retries', 'agent'],
    ]);
  });
});

describe("the side panel's +", () => {
  it("lists every pane in Claude's groups", () => {
    const entries = addEntries(() => {});
    expect(entries.map((e) => (e.type === 'item' ? e.label : e.type))).toEqual([
      'Changes',
      'Browser',
      'Files',
      'Terminal',
      'separator',
      'Side chat',
      'Background tasks',
      'Plan',
    ]);
  });

  it('offers Plan and Background tasks only once there is something to show, as Claude does', () => {
    const labels = (shown: { plan: boolean; background: boolean }) =>
      addEntries(() => {}, shown).map((e) => (e.type === 'item' ? e.label : e.type));
    expect(labels({ plan: false, background: false })).toEqual(['Changes', 'Browser', 'Files', 'Terminal', 'separator', 'Side chat']);
    expect(labels({ plan: true, background: false })).toEqual(['Changes', 'Browser', 'Files', 'Terminal', 'separator', 'Side chat', 'Plan']);
    expect(labels({ plan: false, background: true })).toEqual([
      'Changes',
      'Browser',
      'Files',
      'Terminal',
      'separator',
      'Side chat',
      'Background tasks',
    ]);
  });
});
