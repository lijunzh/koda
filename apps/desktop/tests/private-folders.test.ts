// The private folders in Settings and on a project's page, which the main
// process reads and writes in config.toml and in the project, through the server.
import { describe, expect, it } from 'vitest';
import {
  addPrivateFolder,
  addProjectFolder,
  type PrivateFolderDeps,
  readPrivateFolders,
  readProjectFolders,
  setPrivateFolder,
  setProjectFolder,
} from '../src/main/private-folders';
import type { FolderAccess } from '../src/protocol/types.gen';
import { openedBy, projectNote } from '../src/renderer/PrivateFolders';

type List = Record<string, FolderAccess>;

/** A server with this list and one project, Household; `picked` in the dialog. */
function server(list: List, own: List = {}, picked: string | null = null, confirmed = true) {
  const state = { list, own, writes: 0 };
  const deps: PrivateFolderDeps = {
    home: '/Users/me',
    pick: async () => picked,
    confirmOpen: async () => confirmed,
    isFile: (path) => path.endsWith('.md'),
    inRepository: (path) => path === '/Users/me/notes',
    request: async (method, params) => {
      const project = () => ({ id: 'h', name: 'Household', roots: [], folderAccess: state.own });
      const p = params as { edits: Array<{ keyPath: string; value: List | null }>; expectedVersion?: string; folderAccess: List };
      await new Promise((resolve) => setTimeout(resolve, 1));
      switch (method) {
        case 'config/read':
          return { config: { folder_access: { ...state.list } }, layers: [{ name: { type: 'user' }, version: `v${state.writes}` }] };
        case 'config/batchWrite':
          expect(p.edits.map((e) => e.keyPath)).toEqual(['folder_access']);
          expect(p.expectedVersion).toBe(`v${state.writes}`);
          state.list = p.edits[0].value ?? {};
          state.writes++;
          return {};
        case 'project/list':
          return { data: [project()] };
        case 'project/update':
          state.own = p.folderAccess;
          state.writes++;
        // falls through
        case 'project/read':
          return { project: project() };
        default:
          throw new Error(method);
      }
    },
  };
  return { deps, state };
}

describe('the folders closed to every thread', () => {
  it('are listed with the projects that open them, however the path is written', async () => {
    const { deps } = server({ '~/notes/People': 'deny', '~/notes/Family': 'ask' }, { '/Users/me/notes/Family/': 'open', '/Users/me/notes/People': 'open' });
    expect(await readPrivateFolders(deps)).toEqual([
      { path: '~/notes/Family', file: false, access: 'ask', within: false, openedBy: ['Household'] },
      { path: '~/notes/People', file: false, access: 'deny', within: false, openedBy: [] },
    ]);
    expect(openedBy(['A', 'B', 'C'])).toBe('A, B and C open it');
    expect(openedBy([])).toBeUndefined();
  });

  it('gain the one the user picks, once', async () => {
    const { deps, state } = server({ '~/notes/Family': 'deny' }, {}, '/Users/me/notes/Journal');
    await addPrivateFolder(deps);
    expect(state.list).toEqual({ '~/notes/Family': 'deny', '/Users/me/notes/Journal': 'ask' });
    for (const [picked, writes] of [['/Users/me/notes/Family', 0], [null, 0]] as const) {
      const same = server({ '~/notes/Family': 'deny' }, {}, picked);
      await addPrivateFolder(same.deps);
      expect(same.state).toEqual({ list: { '~/notes/Family': 'deny' }, own: {}, writes });
    }
  });

  it('change, and open to every thread only once the user confirms', async () => {
    const { deps, state } = server({ '~/a': 'ask', '~/b': 'ask' });
    await setPrivateFolder(deps, { path: '~/a', access: 'deny' });
    expect(state.list).toEqual({ '~/a': 'deny', '~/b': 'ask' });
    await setPrivateFolder(deps, { path: '~/b', access: null });
    expect(state.list).toEqual({ '~/a': 'deny' });
    const no = server({ '~/a': 'ask' }, {}, null, false);
    await setPrivateFolder(no.deps, { path: '~/a', access: null });
    expect(no.state.writes).toBe(0);
    for (const sent of [{ path: '~/c', access: 'ask' }, { path: '~/a', access: 'open' }, { path: '~/a' }, null]) {
      await expect(setPrivateFolder(deps, sent)).rejects.toThrow('refused');
    }
  });
});

describe('changes to the list', () => {
  it('keep each other when they come at once', async () => {
    const { deps, state } = server({ '~/a': 'ask', '~/b': 'ask', '~/c': 'ask' }, {}, '/Users/me/d');
    await Promise.all([
      setPrivateFolder(deps, { path: '~/a', access: 'deny' }),
      setPrivateFolder(deps, { path: '~/b', access: 'deny' }),
      addPrivateFolder(deps),
      setProjectFolder(deps, { projectId: 'h', path: '~/c', access: 'open' }),
    ]);
    expect(state.list).toEqual({ '~/a': 'deny', '~/b': 'deny', '~/c': 'ask', '/Users/me/d': 'ask' });
    expect(state.own).toEqual({ '~/c': 'open' });
  });

  it('ask only where every thread can read the folder then', async () => {
    const list: List = { '~/notes': 'ask', '~/notes/open': 'open', '~/notes/more': 'deny' };
    for (const path of ['~/notes/open', '~/notes/more']) {
      const { deps, state } = server(list, {}, null, false);
      await setPrivateFolder(deps, { path, access: null });
      expect(state.list).not.toHaveProperty([path]);
    }
    const { deps } = server(list);
    await expect(setPrivateFolder(deps, { path: 'constructor', access: 'ask' })).rejects.toThrow('refused');
  });

  it('close one that was listed as open, and show what is in one closed for good as that', async () => {
    const { deps, state } = server({ '~/notes': 'ask', '~/notes/open': 'open' }, {}, '/Users/me/notes/open');
    await addPrivateFolder(deps);
    expect(state.list['~/notes/open']).toBe('ask');
    const shown = await readPrivateFolders(server({ '~/notes': 'deny', '~/notes/a': 'ask' }).deps);
    expect(shown.map((f) => [f.access, f.within])).toEqual([
      ['deny', false],
      ['deny', true],
    ]);
  });
});

describe('the folders of a project', () => {
  const list: List = { '~/notes/Family': 'ask', '~/notes/Passwords': 'deny', '~/notes/People': 'ask' };

  it('are those of Settings and its own, each with why it is so', async () => {
    const { deps } = server(list, { '/Users/me/notes/Family': 'open', '~/notes/Passwords': 'open', '~/work': 'ask' });
    const { folders, repositories } = await readProjectFolders(deps, 'h');
    expect(folders.map((f) => [f.path, f.access, projectNote(f)])).toEqual([
      ['~/notes/Family', 'open', 'Open here only'],
      ['~/notes/Passwords', 'deny', 'Closed for good in Settings, so no project opens it'],
      ['~/notes/People', 'ask', 'As in Settings'],
      ['~/work', 'ask', 'Closed here only'],
    ]);
    expect(repositories).toEqual(['/Users/me/notes']);
    expect(projectNote({ path: 'x', file: true, usual: 'ask', access: 'deny', forGood: false })).toBe('Closed for good here');
  });

  it('are kept with the project only where it differs from Settings', async () => {
    const { deps, state } = server(list);
    await setProjectFolder(deps, { projectId: 'h', path: '~/notes/Family', access: 'open' });
    expect(state.own).toEqual({ '~/notes/Family': 'open' });
    const back = await setProjectFolder(deps, { projectId: 'h', path: '~/notes/Family', access: 'ask' });
    expect(state.own).toEqual({});
    expect(back.folders[0].access).toBe('ask');
    expect(state.list).toEqual(list);
    for (const sent of [
      { projectId: 'h', path: '~/notes/Passwords', access: 'open' },
      { projectId: 'h', path: '~/other', access: 'ask' },
      { projectId: 'h', path: '~/notes/Family', access: 'yes' },
    ]) {
      await expect(setProjectFolder(deps, sent)).rejects.toThrow('refused');
    }
  });

  it('gain one the user picks, which goes again when it is opened', async () => {
    const { deps, state } = server(list, {}, '/Users/me/work');
    await addProjectFolder(deps, 'h');
    expect(state.own).toEqual({ '/Users/me/work': 'ask' });
    const { folders } = await setProjectFolder(deps, { projectId: 'h', path: '/Users/me/work', access: 'open' });
    expect(folders).toHaveLength(3);
  });

  it('open one inside a private folder, which stays open when it is picked again', async () => {
    const { deps, state } = server({ '~/notes': 'ask' }, {}, '/Users/me/notes/work');
    const added = await addProjectFolder(deps, 'h');
    expect(added.folders.map((f) => [f.path, f.access])).toEqual([
      ['/Users/me/notes/work', 'ask'],
      ['~/notes', 'ask'],
    ]);
    for (let i = 0; i < 2; i++) {
      const { folders } = await setProjectFolder(deps, { projectId: 'h', path: '/Users/me/notes/work', access: 'open' });
      expect(state.own).toEqual({ '/Users/me/notes/work': 'open' });
      expect(folders[0].access).toBe('open');
      expect(projectNote(folders[0])).toBe('Open here only');
    }
  });
});
