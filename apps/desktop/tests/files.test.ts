// The Files pane's reads and writes: only inside the thread's folder,
// links followed; text files edited, others shown as what they are.
import { mkdirSync, mkdtempSync, realpathSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { fileExists, FileWatches, type FilesDeps, listFolder, noteNames, readFileIn, relative, writeFileIn } from '../src/main/files';
import { languageFor } from '../src/renderer/CodeEditor';
import { filterTree, restored, visited } from '../src/renderer/FilesPane';

/** What an entry is, or leads to, as the server says. */
const kindOf = (full: string) => {
  const s = statSync(full);
  return { isDirectory: s.isDirectory(), isFile: s.isFile() };
};

function setup() {
  const root = realpathSync(mkdtempSync(path.join(tmpdir(), 'kf-')));
  const folder = path.join(root, 'project');
  mkdirSync(path.join(folder, 'src'), { recursive: true });
  writeFileSync(path.join(folder, 'a.txt'), 'hello\n');
  writeFileSync(path.join(folder, 'bin.dat'), Buffer.from([1, 0, 2]));
  writeFileSync(path.join(root, 'secret.txt'), 'outside\n');
  symlinkSync(path.join(root, 'secret.txt'), path.join(folder, 'link.txt'));
  const written: Array<{ path: string; data: string }> = [];
  const watched: Array<Record<string, unknown>> = [];
  const deps: FilesDeps = {
    request: async (method, params) => {
      const p = (params as { path: string }).path;
      const fs = await import('node:fs');
      if (method === 'thread/read') return { thread: { cwd: folder } };
      if (method === 'fs/readDirectory')
        return {
          entries: fs.readdirSync(p, { withFileTypes: true }).map((e) => ({ fileName: e.name, ...kindOf(path.join(p, e.name)) })),
        };
      if (method === 'fs/getMetadata') return { isFile: fs.statSync(p).isFile(), sizeBytes: fs.statSync(p).size };
      if (method === 'fs/readFile') return { dataBase64: fs.readFileSync(p).toString('base64') };
      if (method === 'fs/watch' || method === 'fs/unwatch') {
        watched.push({ method, ...(params as object) });
        return method === 'fs/watch' ? { path: p } : {};
      }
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
  return { folder, deps, written, watched };
}

describe('files in the thread folder', () => {
  it('lists folders first, reads text, and marks what is not', async () => {
    const { deps } = setup();
    const top = await listFolder(deps, { threadId: 's', dir: '' });
    expect(top.map((e) => [e.name, e.kind])).toEqual([
      ['src', 'dir'],
      ['a.txt', 'file'],
      ['bin.dat', 'file'],
      ['link.txt', 'file'],
    ]);
    expect(await readFileIn(deps, { threadId: 's', path: 'a.txt' })).toEqual({ path: 'a.txt', text: 'hello\n', readOnly: null });
    expect((await readFileIn(deps, { threadId: 's', path: 'bin.dat' })).readOnly).toBe('binary');
  });

  it("doesn't open text in another encoding for editing: saved, its letters would be gone", async () => {
    const { deps, folder } = setup();
    writeFileSync(path.join(folder, 'latin1.txt'), Buffer.from('caf\u00e9\n', 'latin1'));
    writeFileSync(path.join(folder, 'utf8.txt'), 'caf\u00e9 \ufffd\n');
    expect((await readFileIn(deps, { threadId: 's', path: 'latin1.txt' })).readOnly).toBe('binary');
    expect(await readFileIn(deps, { threadId: 's', path: 'utf8.txt' })).toEqual({ path: 'utf8.txt', text: 'caf\u00e9 \ufffd\n', readOnly: null });
  });

  it('refuses a path out of the folder, by .. or by a link', async () => {
    const { deps, folder, written } = setup();
    symlinkSync(path.join(folder, '..', 'missing.txt'), path.join(folder, 'dangling.txt'));
    await expect(writeFileIn(deps, { threadId: 's', path: 'dangling.txt', text: 'x' })).rejects.toThrow(/refused/);
    expect(written).toEqual([]);
    expect(() => relative('../secret.txt')).toThrow(/refused/);
    expect(() => relative('/etc/passwd')).toThrow(/refused/);
    await expect(readFileIn(deps, { threadId: 's', path: 'src/../../secret.txt' })).rejects.toThrow(/refused/);
    await expect(readFileIn(deps, { threadId: 's', path: 'link.txt' })).rejects.toThrow(/refused/);
    await expect(writeFileIn(deps, { threadId: 's', path: 'link.txt', text: 'x' })).rejects.toThrow(/refused/);
  });

  it('saves a file in the folder, a new one too', async () => {
    const { deps, folder, written } = setup();
    await writeFileIn(deps, { threadId: 's', path: 'a.txt', text: 'changed\n' });
    await writeFileIn(deps, { threadId: 's', path: 'src/new.ts', text: 'x' });
    expect(written).toEqual([
      { path: path.join(folder, 'a.txt'), data: 'changed\n' },
      { path: path.join(folder, 'src', 'new.ts'), data: 'x' },
    ]);
  });

  it('saves edits only over the text they were made against, unless told to save over it', async () => {
    const { deps, folder, written } = setup();
    // On disk as the edits began: saved.
    expect(await writeFileIn(deps, { threadId: 's', path: 'a.txt', text: 'mine\n', base: 'hello\n' })).toBe(true);
    expect(written).toHaveLength(1);
    // The model changed it meanwhile: not written, and the answer says so.
    writeFileSync(path.join(folder, 'a.txt'), "the model's\n");
    expect(await writeFileIn(deps, { threadId: 's', path: 'a.txt', text: 'mine\n', base: 'hello\n' })).toBe(false);
    expect(written).toHaveLength(1);
    // Gone from disk counts as changed too.
    expect(await writeFileIn(deps, { threadId: 's', path: 'gone.txt', text: 'mine\n', base: 'hello\n' })).toBe(false);
    expect(written).toHaveLength(1);
    // The warning's Save: over what is there.
    expect(await writeFileIn(deps, { threadId: 's', path: 'a.txt', text: 'mine\n' })).toBe(true);
    expect(written.at(-1)).toEqual({ path: path.join(folder, 'a.txt'), data: 'mine\n' });
    await expect(writeFileIn(deps, { threadId: 's', path: 'a.txt', text: 'x', base: 1 })).rejects.toThrow(/refused/);
  });
});

describe("the files a note's links can name", () => {
  const write = (folder: string, files: string[]) => {
    for (const file of files) {
      mkdirSync(path.dirname(path.join(folder, file)), { recursive: true });
      writeFileSync(path.join(folder, file), 'x');
    }
  };

  it("are those of the vault the note is in, else of its repository, else of the thread's folder", async () => {
    const { deps, folder } = setup();
    write(folder, ['notes/.obsidian/app.json', 'notes/a/One.md', 'notes/target/Two.md', 'code/.git/HEAD', 'code/docs/guide.md', 'code/node_modules/x/README.md', 'loose/x.md']);
    const from = async (note: string) => {
      const { root, files, all } = await noteNames(deps, { threadId: 's', path: note });
      return { root, files: files.sort(), all };
    };
    expect(await from('notes/a/One.md')).toEqual({ root: 'notes', files: ['notes/a/One.md', 'notes/target/Two.md'], all: true });
    expect(await from('code/docs/guide.md')).toEqual({ root: 'code', files: ['code/docs/guide.md'], all: true });
    const { root, files } = await from('loose/x.md');
    expect(root).toBe('');
    expect(files).toEqual(expect.arrayContaining(['a.txt', 'notes/a/One.md', 'loose/x.md']));
  });

  it('are never outside the folder, and a link back into it is followed once', async () => {
    const { deps, folder } = setup();
    write(folder, ['notes/One.md']);
    write(path.dirname(folder), ['private/Secret.md']);
    symlinkSync(path.join(folder, '..', 'private'), path.join(folder, 'notes', 'out'));
    symlinkSync(folder, path.join(folder, 'notes', 'round'));
    const { files } = await noteNames(deps, { threadId: 's', path: 'notes/One.md' });
    expect(files.filter((f) => f.endsWith('One.md'))).toEqual(['notes/One.md']);
    expect(files.filter((f) => f.includes('Secret'))).toEqual([]);
    await expect(noteNames(deps, { threadId: 's', path: '../private/Secret.md' })).rejects.toThrow(/refused/);
  });

  it('says whether a path is a file in the folder, and no for one outside it', async () => {
    const { deps } = setup();
    const there = (p: unknown) => fileExists(deps, { threadId: 's', path: p });
    expect(await Promise.all(['a.txt', 'src', 'gone.md', '../secret.txt', 'link.txt', 7].map(there))).toEqual([true, false, false, false, false, false]);
  });
});

describe('back and forward in Files', () => {
  it("goes over the files opened, as a browser over pages, and to a page's place", () => {
    let view = { visits: [], at: -1 } as unknown as Parameters<typeof visited>[0];
    const go = (going: Parameters<typeof visited>[1]) => (view = { ...view, ...visited(view, going) });
    const way = () => ({ paths: view.visits.map((v) => v.path + (v.heading ? `#${v.heading}` : '')), at: view.at });
    go({ path: 'a.md' });
    go({ path: 'b.md', heading: 'Greens' });
    expect(way()).toEqual({ paths: ['a.md', 'b.md#Greens'], at: 1 });
    // The open file picked again isn't another stop; a heading of it is.
    go({ path: 'b.md' });
    expect(view.at).toBe(1);
    go({ path: 'b.md', heading: 'Roots' });
    expect(way()).toEqual({ paths: ['a.md', 'b.md#Greens', 'b.md#Roots'], at: 2 });
    // Back to the first, whatever lies between, and another way from there: what was ahead goes.
    go({ path: 'a.md', to: view.visits[0].visit });
    expect(way()).toEqual({ paths: ['a.md', 'b.md#Greens', 'b.md#Roots'], at: 0 });
    go({ path: 'c.md' });
    expect(way()).toEqual({ paths: ['a.md', 'c.md'], at: 1 });
  });

  it('starts at the file whose edits were kept over a restart, also those an older app stored', () => {
    // As 0.10.2 wrote it.
    const stored = { file: { path: 'a.md', text: 'mine', readOnly: null }, base: 'theirs', saved: 'unsaved', stale: false, leaving: null };
    const view = restored(stored);
    expect(view).toMatchObject({ ...stored, source: false, at: 0 });
    expect(view.visits.map((v) => v.path)).toEqual(['a.md']);
    expect(view.expanded.size).toBe(0);
  });
});

describe('watching files in the thread folder', () => {
  it('watches folders and files inside it, by an id it makes, and unwatches only its own', async () => {
    const { deps, folder, watched } = setup();
    const watches = new FileWatches();
    const top = await watches.watch(deps, { threadId: 's', path: '' });
    const file = await watches.watch(deps, { threadId: 's', path: 'src/../a.txt' });
    expect(top).not.toBe(file);
    expect(watched).toEqual([
      { method: 'fs/watch', watchId: top, path: folder },
      { method: 'fs/watch', watchId: file, path: path.join(folder, 'a.txt') },
    ]);
    await expect(watches.watch(deps, { threadId: 's', path: '../secret.txt' })).rejects.toThrow(/refused/);
    await expect(watches.watch(deps, { threadId: 's', path: 'link.txt' })).rejects.toThrow(/refused/);
    await expect(watches.watch(deps, { threadId: 's', path: 'missing.txt' })).rejects.toThrow();
    await watches.unwatch(deps, top);
    expect(watched.at(-1)).toEqual({ method: 'fs/unwatch', watchId: top });
    // Once, and only ids this window made.
    await expect(watches.unwatch(deps, top)).rejects.toThrow(/refused/);
    await expect(watches.unwatch(deps, 'terminal-1')).rejects.toThrow(/refused/);
    expect(watched).toHaveLength(3);
  });

  it('stops every watch when the page that made them is gone', async () => {
    const { deps, watched } = setup();
    const watches = new FileWatches();
    const top = await watches.watch(deps, { threadId: 's', path: '' });
    const file = await watches.watch(deps, { threadId: 's', path: 'a.txt' });
    await watches.clear(deps);
    expect(watched.slice(2)).toEqual([
      { method: 'fs/unwatch', watchId: top },
      { method: 'fs/unwatch', watchId: file },
    ]);
    // A new page's ids aren't the old page's.
    await expect(watches.unwatch(deps, top)).rejects.toThrow(/refused/);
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

describe("the editor's language", () => {
  it('follows the file name, and is none for a name it does not know', () => {
    expect(languageFor('src/main.ts')?.name).toBe('TypeScript');
    expect(languageFor('koda-core/src/lib.rs')?.name).toBe('Rust');
    expect(languageFor('notes/README.md')?.name).toBe('Markdown');
    expect(languageFor('Dockerfile')?.name).toBe('Dockerfile');
    expect(languageFor('data.unknownext')).toBeNull();
  });
});
