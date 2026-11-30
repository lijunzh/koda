// The Environment card: its rows and what each menu offers, and the main
// process's folder actions, which take a session and a kind, never a path.
import { describe, expect, it } from 'vitest';
import { expandHome, type FolderDeps, folderFor, openTerminalIn, revealFolder, workingTreeDiff } from '../src/main/folders';
import { environmentRows, isVault } from '../src/renderer/environment';

describe('the Environment card', () => {
  it('lists the folder, the branch and the notes vault, each with its menu', () => {
    const rows = environmentRows({
      folder: '/Users/me/repo/koda',
      gitInfo: { branch: 'main', sha: 'a'.repeat(40), originUrl: 'https://github.com/o/koda' },
      vault: '~/notes',
      mac: true,
    });
    expect(rows.map((row) => [row.key, row.name, row.detail, row.copy, row.folder, row.actions])).toEqual([
      ['project', 'koda', '/Users/me/repo', '/Users/me/repo/koda', 'project', ['reveal', 'copy', 'terminal']],
      ['branch', 'main', undefined, 'main', 'project', ['copy', 'terminal']],
      ['vault', 'notes', '~', '~/notes', 'vault', ['reveal', 'copy', 'terminal']],
    ]);
    expect(rows[1].title).toBe('main · https://github.com/o/koda');
  });

  it('names a detached head by its commit, and copies the commit', () => {
    const [, branch] = environmentRows({
      folder: '/w/koda',
      gitInfo: { sha: '0123456789abcdef' },
      vault: null,
      mac: true,
    });
    expect([branch.name, branch.copy]).toEqual(['detached at 0123456', '0123456789abcdef']);
  });

  it('shows no branch outside a repository, and no vault when none is set', () => {
    const rows = environmentRows({ folder: '/w/plain', gitInfo: null, vault: null, mac: true });
    expect(rows.map((row) => row.key)).toEqual(['project']);
  });

  it('offers no terminal off a Mac', () => {
    const rows = environmentRows({ folder: '/w/koda', gitInfo: { branch: 'main' }, vault: null, mac: false });
    expect(rows.map((row) => row.actions)).toEqual([['reveal', 'copy'], ['copy']]);
  });

  it('leaves the vault out when the session works in it', () => {
    for (const [folder, vault, same] of [
      ['/Users/me/notes', '~/notes', true],
      ['/Users/me/notes/', '~/notes/', true],
      ['/Users/me/repo/notes', '~/repo/notes', true],
      ['/notes', '~/notes', false],
      ['/Users/me/other-notes', '~/notes', false],
      ['/srv/notes', '/srv/notes', true],
      ['/srv/notes', '/srv/other', false],
    ] as const) {
      expect(isVault(folder, vault), `${folder} and ${vault}`).toBe(same);
    }
    const rows = environmentRows({ folder: '/Users/me/notes', gitInfo: null, vault: '~/notes', mac: true });
    expect(rows.map((row) => row.key)).toEqual(['project']);
  });
});

function deps(cwd: unknown, vault: string | null, folders: string[]) {
  const done: string[] = [];
  const all: FolderDeps = {
    request: async (method) => {
      if (method === 'session/read') return { session: { id: 's1', cwd } };
      if (method === 'config/read') return { config: vault === null ? {} : { notes_vault: vault } };
      throw new Error(`unexpected ${method}`);
    },
    isFolder: async (folder) => folders.includes(folder),
    reveal: (folder) => void done.push(`reveal ${folder}`),
    openTerminal: async (folder) => void done.push(`terminal ${folder}`),
  };
  return { all, done };
}

describe('the folder actions', () => {
  it('act on the folder the server or config.toml names', async () => {
    const { all, done } = deps('/w/koda', '~/notes', ['/w/koda', '/home/me/notes']);
    await revealFolder(all, { sessionId: 's1', folder: 'project' });
    await openTerminalIn(all, { sessionId: 's1', folder: 'project' });
    expect(done).toEqual(['reveal /w/koda', 'terminal /w/koda']);
    expect(expandHome('~/notes', '/home/me')).toBe('/home/me/notes');
    expect(expandHome('~', '/home/me')).toBe('/home/me');
    expect(expandHome('/srv/notes', '/home/me')).toBe('/srv/notes');
  });

  it('refuse what the page could make up, and a folder that isn’t here', async () => {
    const { all, done } = deps('/w/koda', null, ['/w/koda']);
    for (const [sent, why] of [
      [{ sessionId: 's1', folder: '/etc' }, 'project or vault'],
      [{ sessionId: 's1', folder: 'project', path: '/etc' }, null],
      [{ folder: 'project' }, 'no session'],
      [null, 'no session'],
      [{ sessionId: 's1', folder: 'vault' }, 'no vault folder'],
    ] as const) {
      const found = folderFor(all, sent);
      if (why === null) {
        // An extra `path` is ignored: the folder is still the session's.
        expect(await found).toBe('/w/koda');
      } else {
        await expect(found, JSON.stringify(sent)).rejects.toThrow(why);
      }
    }
    const gone = deps('/w/deleted', null, []);
    await expect(revealFolder(gone.all, { sessionId: 's1', folder: 'project' })).rejects.toThrow("isn't a folder here");
    const relative = deps('relative/dir', null, ['relative/dir']);
    await expect(folderFor(relative.all, { sessionId: 's1', folder: 'project' })).rejects.toThrow('no project folder');
    expect(done).toEqual([]);
  });
});

describe("the working tree's changes", () => {
  it("ask the server about the session's own folder, never one the page names", async () => {
    const asked: Array<[string, unknown]> = [];
    const all: FolderDeps = {
      request: async (method, params) => {
        asked.push([method, params]);
        if (method === 'session/read') return { session: { id: 's1', cwd: '/w/koda' } };
        if (method === 'gitDiffToRemote') return { sha: 'abc', diff: '' };
        throw new Error(`unexpected ${method}`);
      },
      isFolder: async (folder) => folder === '/w/koda',
      reveal: () => {},
      openTerminal: async () => {},
    };
    expect(await workingTreeDiff(all, { sessionId: 's1', cwd: '/etc' })).toEqual({ sha: 'abc', diff: '' });
    expect(asked.at(-1)).toEqual(['gitDiffToRemote', { cwd: '/w/koda' }]);
    await expect(workingTreeDiff(all, {})).rejects.toThrow('no session');
  });
});
