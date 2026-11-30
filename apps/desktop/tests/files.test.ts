// The Files pane's reads and writes: only inside the session's folder,
// links followed; text files edited, others shown as what they are.
import { mkdirSync, mkdtempSync, realpathSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { type FilesDeps, listFolder, readFileIn, relative, writeFileIn } from '../src/main/files';
import { filterTree } from '../src/renderer/FilesPane';

function setup() {
  const root = realpathSync(mkdtempSync(path.join(tmpdir(), 'kf-')));
  const folder = path.join(root, 'project');
  mkdirSync(path.join(folder, 'src'), { recursive: true });
  writeFileSync(path.join(folder, 'a.txt'), 'hello\n');
  writeFileSync(path.join(folder, 'bin.dat'), Buffer.from([1, 0, 2]));
  writeFileSync(path.join(root, 'secret.txt'), 'outside\n');
  symlinkSync(path.join(root, 'secret.txt'), path.join(folder, 'link.txt'));
  const written: Array<{ path: string; data: string }> = [];
  const deps: FilesDeps = {
    request: async (method, params) => {
      const p = (params as { path: string }).path;
      const fs = await import('node:fs');
      if (method === 'session/read') return { session: { cwd: folder } };
      if (method === 'fs/readDirectory')
        return {
          entries: fs.readdirSync(p, { withFileTypes: true }).map((e) => ({ fileName: e.name, isDirectory: e.isDirectory(), isFile: e.isFile() || e.isSymbolicLink() })),
        };
      if (method === 'fs/getMetadata') return { isFile: fs.statSync(p).isFile(), sizeBytes: fs.statSync(p).size };
      if (method === 'fs/readFile') return { dataBase64: fs.readFileSync(p).toString('base64') };
      if (method === 'fs/writeFile') {
        written.push({ path: p, data: Buffer.from((params as { dataBase64: string }).dataBase64, 'base64').toString() });
        return {};
      }
      throw new Error(method);
    },
    isFolder: async () => true,
    reveal: () => {},
    openTerminal: async () => {},
  };
  return { folder, deps, written };
}

describe('files in the session folder', () => {
  it('lists folders first, reads text, and marks what is not', async () => {
    const { deps } = setup();
    const top = await listFolder(deps, { sessionId: 's', dir: '' });
    expect(top.map((e) => [e.name, e.kind])).toEqual([
      ['src', 'dir'],
      ['a.txt', 'file'],
      ['bin.dat', 'file'],
      ['link.txt', 'file'],
    ]);
    expect(await readFileIn(deps, { sessionId: 's', path: 'a.txt' })).toEqual({ path: 'a.txt', text: 'hello\n', readOnly: null });
    expect((await readFileIn(deps, { sessionId: 's', path: 'bin.dat' })).readOnly).toBe('binary');
  });

  it('refuses a path out of the folder, by .. or by a link', async () => {
    const { deps } = setup();
    expect(() => relative('../secret.txt')).toThrow(/refused/);
    expect(() => relative('/etc/passwd')).toThrow(/refused/);
    await expect(readFileIn(deps, { sessionId: 's', path: 'src/../../secret.txt' })).rejects.toThrow(/refused/);
    await expect(readFileIn(deps, { sessionId: 's', path: 'link.txt' })).rejects.toThrow(/refused/);
    await expect(writeFileIn(deps, { sessionId: 's', path: 'link.txt', text: 'x' })).rejects.toThrow(/refused/);
  });

  it('saves a file in the folder, a new one too', async () => {
    const { deps, folder, written } = setup();
    await writeFileIn(deps, { sessionId: 's', path: 'a.txt', text: 'changed\n' });
    await writeFileIn(deps, { sessionId: 's', path: 'src/new.ts', text: 'x' });
    expect(written).toEqual([
      { path: path.join(folder, 'a.txt'), data: 'changed\n' },
      { path: path.join(folder, 'src', 'new.ts'), data: 'x' },
    ]);
  });
});

describe('the file tree filter', () => {
  it('keeps the matches and the folders on the way to them', () => {
    const children = new Map([
      ['', [{ name: 'src', path: 'src', kind: 'dir' as const }, { name: 'README.md', path: 'README.md', kind: 'file' as const }]],
      ['src', [{ name: 'main.ts', path: 'src/main.ts', kind: 'file' as const }]],
    ]);
    expect([...filterTree(children, 'MAIN')].sort()).toEqual(['src', 'src/main.ts']);
  });
});
