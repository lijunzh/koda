// Starting and deleting sessions, which the main process does with the
// system's dialogs.
import { describe, expect, it } from 'vitest';
import {
  archiveSession,
  deleteSession,
  folderIsRepository,
  pickFolder,
  type SessionActionDeps,
  setMode,
  startSession,
} from '../src/main/sessions';

function deps(over: Partial<SessionActionDeps> = {}) {
  const sent: Array<[string, unknown]> = [];
  const all: SessionActionDeps = {
    request: async (method, params) => {
      sent.push([method, params]);
      if (method === 'session/start') return { session: { id: 'new', cwd: (params as { cwd: string }).cwd } };
      if (method === 'session/read') return { session: { id: 's1', name: null, preview: 'fix the bug' } };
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

describe('session actions', () => {
  it('starts a session in a worktree of its own when asked, and tells which folders can have one', async () => {
    const { all, sent } = deps();
    const picked = new Set<string>(['/work/project', '/work/notes']);
    await startSession(all, picked, { folder: '/work/project', worktree: true });
    expect(sent).toEqual([['session/start', { cwd: '/work/project', worktree: true }]]);
    await expect(startSession(all, picked, { folder: '/work/project', worktree: 'yes' })).rejects.toThrow(/worktree/);
    expect(await folderIsRepository(all, picked, '/work/project')).toBe(true);
    expect(await folderIsRepository(all, picked, '/work/notes')).toBe(false);
    // Only a folder a session may start in.
    await expect(folderIsRepository(all, new Set(), '/elsewhere')).rejects.toThrow(/refused/);
  });

  it("archives a session, asking first when its worktree's changes would go with it", async () => {
    let refuse = true;
    let refusal: Record<string, unknown> = { uncommittedChanges: true, commitsOnNoBranch: 0 };
    const asked: string[] = [];
    const run = (answer: boolean) =>
      deps({
        request: async (method, params) => {
          if (method === 'session/read') return { session: { id: 's1', name: 'Fix it', preview: '' } };
          const p = params as { discardWorktreeChanges?: boolean };
          if (method === 'session/archive' && refuse && !p.discardWorktreeChanges) {
            throw Object.assign(new Error('work to lose'), { data: { worktreeChanges: true, worktree: '/wt/proj', ...refusal } });
          }
          sent.push([method, params]);
          return {};
        },
        confirmArchiveAnyway: async (label, worktree, lost) => (asked.push(`${label} ${worktree}: ${lost}`), answer),
      });
    const sent: Array<[string, unknown]> = [];
    expect(await archiveSession(run(false).all, 's1')).toBe(false);
    expect(sent).toEqual([]);
    expect(await archiveSession(run(true).all, 's1')).toBe(true);
    expect(sent).toEqual([['session/archive', { sessionId: 's1', discardWorktreeChanges: true }]]);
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
      expect(await archiveSession(run(false).all, 's1')).toBe(false);
      expect(sent).toEqual([]);
      expect(asked.pop()).toBe(`Fix it /wt/proj: ${lost}`);
    }
    // Nothing to lose: archived at once.
    refuse = false;
    sent.length = 0;
    expect(await archiveSession(run(false).all, 's1')).toBe(true);
    expect(sent).toEqual([['session/archive', { sessionId: 's1' }]]);
  });

  it('starts a session in a folder the user picked in the dialog', async () => {
    const { all, sent } = deps();
    const picked = new Set<string>();
    expect(await pickFolder(all, picked)).toBe('/work/project');
    expect(await startSession(all, picked, { folder: '/work/project' })).toMatchObject({ id: 'new', cwd: '/work/project' });
    expect(sent).toEqual([['session/start', { cwd: '/work/project' }]]);
  });

  it('remembers nothing when the user cancels the picker', async () => {
    const { all } = deps({ pickFolder: async () => null });
    const picked = new Set<string>();
    expect(await pickFolder(all, picked)).toBeNull();
    expect(picked.size).toBe(0);
  });

  it('starts a session in a folder that already has one, and in no other the page names', async () => {
    const sent: Array<[string, unknown]> = [];
    const { all } = deps({
      request: async (method, params) => {
        sent.push([method, params]);
        if (method === 'session/list') return { data: (params as { cwd: string }).cwd === '/work/known' ? [{ id: 's1' }] : [] };
        if (method === 'session/start') return { session: { id: 'new' } };
        return {};
      },
    });
    await startSession(all, new Set(), { folder: '/work/known' });
    expect(sent.at(-1)).toEqual(['session/start', { cwd: '/work/known' }]);
    await expect(startSession(all, new Set(), { folder: '/etc' })).rejects.toThrow(/a folder the user picked/);
    await expect(startSession(all, new Set(), {})).rejects.toThrow(/a folder/);
    expect(sent.filter(([method]) => method === 'session/start')).toHaveLength(1);
  });

  it('takes a provider only from the server\'s list, and never an endpoint', async () => {
    const sent: Array<[string, unknown]> = [];
    const { all } = deps({
      request: async (method, params) => {
        sent.push([method, params]);
        if (method === 'modelProvider/list') return { data: [{ id: 'anthropic' }, { id: 'lm-studio' }] };
        if (method === 'session/start') return { session: { id: 'new' } };
        return {};
      },
    });
    const picked = new Set(['/work/project']);
    await startSession(all, picked, { folder: '/work/project', provider: 'anthropic', model: 'claude-opus' });
    expect(sent.at(-1)).toEqual(['session/start', { cwd: '/work/project', modelProvider: 'anthropic', model: 'claude-opus' }]);
    await expect(startSession(all, picked, { folder: '/work/project', provider: 'evil' })).rejects.toThrow(/a provider the server lists/);
    await expect(startSession(all, picked, { folder: '/work/project', baseUrl: 'http://evil' })).rejects.toThrow(/not baseUrl/);
    await expect(startSession(all, picked, { folder: '/work/project', config: {} })).rejects.toThrow(/not config/);
    expect(sent.filter(([method]) => method === 'session/start')).toHaveLength(1);
  });

  it('deletes only what the user confirmed, named as the server stores it', async () => {
    let asked = '';
    const { all, sent } = deps({ confirmDelete: async (label) => ((asked = label), true) });
    expect(await deleteSession(all, 's1')).toBe(true);
    expect(asked).toBe('fix the bug');
    expect(sent.map(([m]) => m)).toEqual(['session/read', 'session/delete']);

    const declined = deps({ confirmDelete: async () => false });
    expect(await deleteSession(declined.all, 's1')).toBe(false);
    expect(declined.sent.map(([m]) => m)).toEqual(['session/read']);
  });

  it('refuses an id that is not one', async () => {
    await expect(deleteSession(deps().all, 42)).rejects.toThrow(/session id/);
    await expect(deleteSession(deps().all, '')).rejects.toThrow(/session id/);
  });
});

describe('mode', () => {
  it('lowers to Plan at once, and raises to Auto only once the user confirms', async () => {
    const plan = deps();
    expect(await setMode(plan.all, 's1', 'plan')).toBe(true);
    expect(plan.sent).toEqual([['session/settings/update', { sessionId: 's1', mode: 'plan' }]]);

    let asked = '';
    const auto = deps({ confirmAuto: async (label) => ((asked = label), true) });
    expect(await setMode(auto.all, 's1', 'auto')).toBe(true);
    expect(asked).toBe('fix the bug');
    expect(auto.sent.at(-1)).toEqual(['session/settings/update', { sessionId: 's1', mode: 'auto' }]);

    const no = deps({ confirmAuto: async () => false });
    expect(await setMode(no.all, 's1', 'auto')).toBe(false);
    expect(no.sent.map(([m]) => m)).toEqual(['session/read']);
    await expect(setMode(no.all, 's1', 'safe')).rejects.toThrow(/auto or plan/);
  });
});
