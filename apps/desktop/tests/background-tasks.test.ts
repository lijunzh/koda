// Background tasks as Claude Code's pane groups them: what left the list
// finished, ending as the server or this window said, newest first; a
// non-zero exit or a signal reads "Failed".
import { describe, expect, it } from 'vitest';
import { clearFinished, endLabel, failed, type FinishedTask, runningTasks, type Task, tasksOf, update } from '../src/renderer/BackgroundTasks';
import { addEntries } from '../src/renderer/SidePanel';

const task = (id: string, startedAt = 0): Task => ({ id, title: id, kind: 'command', detail: id, startedAt });

describe('background tasks', () => {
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
    ]);
  });
});
