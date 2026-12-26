// Starting and deleting threads, which the main process does with the
// system's dialogs.
import { describe, expect, it } from 'vitest';
import {
  archiveThread,
  deleteThread,
  folderIsRepository,
  pickFolder,
  type ThreadActionDeps,
  setMode,
  startThread,
} from '../src/main/threads';

function deps(over: Partial<ThreadActionDeps> = {}) {
  const sent: Array<[string, unknown]> = [];
  const all: ThreadActionDeps = {
    request: async (method, params) => {
      sent.push([method, params]);
      if (method === 'thread/start') return { thread: { id: 'new', cwd: (params as { cwd: string }).cwd } };
      if (method === 'thread/read') return { thread: { id: 's1', name: null, preview: 'fix the bug' } };
      return {};
    },
    pickFolder: async () => '/work/project',
    confirmDelete: async () => true,
    confirmAuto: async () => true,
    isRepository: async (folder) => folder === '/work/project',
    confirmArchiveAnyway: async () => true,
    ...over,
  };
  return { all, sent };
}

describe('thread actions', () => {
  it('starts a thread in a worktree of its own when asked, and tells which folders can have one', async () => {
    const { all, sent } = deps();
    const picked = new Set<string>(['/work/project', '/work/notes']);
    await startThread(all, picked, { folder: '/work/project', worktree: true });
    expect(sent).toEqual([['thread/start', { cwd: '/work/project', worktree: true }]]);
    await expect(startThread(all, picked, { folder: '/work/project', worktree: 'yes' })).rejects.toThrow(/worktree/);
    expect(await folderIsRepository(all, picked, '/work/project')).toBe(true);
    expect(await folderIsRepository(all, picked, '/work/notes')).toBe(false);
    // Only a folder a thread may start in.
    await expect(folderIsRepository(all, new Set(), '/elsewhere')).rejects.toThrow(/refused/);
  });

  it("archives a thread, asking first when its worktree's changes would go with it", async () => {
    let refuse = true;
    let refusal: Record<string, unknown> = { uncommittedChanges: true, commitsOnNoBranch: 0 };
    const asked: string[] = [];
    const run = (answer: boolean) =>
      deps({
        request: async (method, params) => {
          if (method === 'thread/read') return { thread: { id: 's1', name: 'Fix it', preview: '' } };
          const p = params as { discardWorktreeChanges?: boolean };
          if (method === 'thread/archive' && refuse && !p.discardWorktreeChanges) {
            throw Object.assign(new Error('work to lose'), { data: { worktreeChanges: true, worktree: '/wt/proj', ...refusal } });
          }
          sent.push([method, params]);
          return {};
        },
        confirmArchiveAnyway: async (label, worktree, lost) => (asked.push(`${label} ${worktree}: ${lost}`), answer),
      });
    const sent: Array<[string, unknown]> = [];
    expect(await archiveThread(run(false).all, 's1')).toBe(false);
    expect(sent).toEqual([]);
    expect(await archiveThread(run(true).all, 's1')).toBe(true);
    expect(sent).toEqual([['thread/archive', { threadId: 's1', discardWorktreeChanges: true }]]);
    expect(asked).toEqual(['Fix it /wt/proj: uncommitted changes', 'Fix it /wt/proj: uncommitted changes']);
    // Commits on no branch are work too, and the dialog says which.
    asked.length = 0;
    for (const [data, lost] of [
      [{ uncommittedChanges: false, commitsOnNoBranch: 1 }, 'a commit on no branch'],
      [{ uncommittedChanges: false, commitsOnNoBranch: 3 }, '3 commits on no branch'],
      [{ uncommittedChanges: true, commitsOnNoBranch: 2 }, 'uncommitted changes and 2 commits on no branch'],
    ] as const) {
      refusal = data;
      sent.length = 0;
      expect(await archiveThread(run(false).all, 's1')).toBe(false);
      expect(sent).toEqual([]);
      expect(asked.pop()).toBe(`Fix it /wt/proj: ${lost}`);
    }
    // Nothing to lose: archived at once.
    refuse = false;
    sent.length = 0;
    expect(await archiveThread(run(false).all, 's1')).toBe(true);
    expect(sent).toEqual([['thread/archive', { threadId: 's1' }]]);
  });

  it('starts a thread in a folder the user picked in the dialog', async () => {
    const { all, sent } = deps();
    const picked = new Set<string>();
    expect(await pickFolder(all, picked)).toBe('/work/project');
    expect(await startThread(all, picked, { folder: '/work/project' })).toMatchObject({ id: 'new', cwd: '/work/project' });
    expect(sent).toEqual([['thread/start', { cwd: '/work/project' }]]);
  });

  it('remembers nothing when the user cancels the picker', async () => {
    const { all } = deps({ pickFolder: async () => null });
    const picked = new Set<string>();
    expect(await pickFolder(all, picked)).toBeNull();
    expect(picked.size).toBe(0);
  });

  it('starts a thread in a folder that already has one, and in no other the page names', async () => {
    const sent: Array<[string, unknown]> = [];
    const { all } = deps({
      request: async (method, params) => {
        sent.push([method, params]);
        if (method === 'thread/list') return { data: (params as { cwd: string }).cwd === '/work/known' ? [{ id: 's1' }] : [] };
        if (method === 'thread/start') return { thread: { id: 'new' } };
        return {};
      },
    });
    await startThread(all, new Set(), { folder: '/work/known' });
    expect(sent.at(-1)).toEqual(['thread/start', { cwd: '/work/known' }]);
    await expect(startThread(all, new Set(), { folder: '/etc' })).rejects.toThrow(/a folder the user picked/);
    await expect(startThread(all, new Set(), {})).rejects.toThrow(/a folder/);
    expect(sent.filter(([method]) => method === 'thread/start')).toHaveLength(1);
  });

  it('takes a provider only from the server\'s list, and never an endpoint', async () => {
    const sent: Array<[string, unknown]> = [];
    const { all } = deps({
      request: async (method, params) => {
        sent.push([method, params]);
        if (method === 'modelProvider/list') return { data: [{ id: 'anthropic' }, { id: 'lm-studio' }] };
        if (method === 'thread/start') return { thread: { id: 'new' } };
        return {};
      },
    });
    const picked = new Set(['/work/project']);
    await startThread(all, picked, { folder: '/work/project', provider: 'anthropic', model: 'claude-opus' });
    expect(sent.at(-1)).toEqual(['thread/start', { cwd: '/work/project', modelProvider: 'anthropic', model: 'claude-opus' }]);
    await expect(startThread(all, picked, { folder: '/work/project', provider: 'evil' })).rejects.toThrow(/a provider the server lists/);
    await expect(startThread(all, picked, { folder: '/work/project', baseUrl: 'http://evil' })).rejects.toThrow(/not baseUrl/);
    await expect(startThread(all, picked, { folder: '/work/project', config: {} })).rejects.toThrow(/not config/);
    expect(sent.filter(([method]) => method === 'thread/start')).toHaveLength(1);
  });

  it('deletes only what the user confirmed, named as the server stores it', async () => {
    let asked = '';
    const { all, sent } = deps({ confirmDelete: async (label) => ((asked = label), true) });
    expect(await deleteThread(all, 's1')).toBe(true);
    expect(asked).toBe('fix the bug');
    expect(sent.map(([m]) => m)).toEqual(['thread/read', 'thread/delete']);

    const declined = deps({ confirmDelete: async () => false });
    expect(await deleteThread(declined.all, 's1')).toBe(false);
    expect(declined.sent.map(([m]) => m)).toEqual(['thread/read']);
  });

  it('refuses an id that is not one', async () => {
    await expect(deleteThread(deps().all, 42)).rejects.toThrow(/thread id/);
    await expect(deleteThread(deps().all, '')).rejects.toThrow(/thread id/);
  });
});

describe('mode', () => {
  it('lowers to Plan at once, and raises to Auto only once the user confirms', async () => {
    const plan = deps();
    expect(await setMode(plan.all, 's1', 'plan')).toBe(true);
    expect(plan.sent).toEqual([['thread/settings/update', { threadId: 's1', mode: 'plan' }]]);

    let asked = '';
    const auto = deps({ confirmAuto: async (label) => ((asked = label), true) });
    expect(await setMode(auto.all, 's1', 'auto')).toBe(true);
    expect(asked).toBe('fix the bug');
    expect(auto.sent.at(-1)).toEqual(['thread/settings/update', { threadId: 's1', mode: 'auto' }]);

    const no = deps({ confirmAuto: async () => false });
    expect(await setMode(no.all, 's1', 'auto')).toBe(false);
    expect(no.sent.map(([m]) => m)).toEqual(['thread/read']);
    await expect(setMode(no.all, 's1', 'safe')).rejects.toThrow(/auto or plan/);
  });
});
