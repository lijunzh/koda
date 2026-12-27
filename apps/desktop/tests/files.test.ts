// The Files pane's reads and writes: only inside the thread's folder,
// links followed; text files edited, others shown as what they are.
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, statSync, symlinkSync, truncateSync, utimesSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { EditorState } from '@codemirror/state';
import { describe, expect, it } from 'vitest';
import { fileExists, FileWatches, type FilesDeps, listFolder, MAX_PICTURE_BYTES, noteNames, openOutside, pictureAt, pictureBytes, readFileIn, relative, writeFileIn } from '../src/main/files';
import { appFor, openByKind, run, type Run } from '../src/main/open-file';
import { languageFor, readAgain } from '../src/renderer/CodeEditor';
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

  it('says where a line ends on the page as in the file: in a vault, unless it is set to strict', async () => {
    const { deps, folder } = setup();
    write(folder, ['notes/.obsidian/workspace.json', 'notes/a/One.md', 'notes/a/one.txt', 'strict/.obsidian/x', 'strict/Two.md', 'odd/.obsidian/app.json', 'odd/Three.md', 'loose/Four.md']);
    writeFileSync(path.join(folder, 'strict/.obsidian/app.json'), '{"strictLineBreaks": true}');
    writeFileSync(path.join(folder, 'odd/.obsidian/app.json'), 'not json');
    mkdirSync(path.join(folder, 'far'));
    symlinkSync(path.dirname(folder), path.join(folder, 'far/.obsidian'));
    writeFileSync(path.join(folder, '..', 'app.json'), '{"strictLineBreaks": true}');
    writeFileSync(path.join(folder, 'far/Five.md'), '');
    const vault = async (p: string) => (await readFileIn(deps, { threadId: 's', path: p })).vault;
    expect(await Promise.all(['notes/a/One.md', 'notes/a/one.txt', 'strict/Two.md', 'odd/Three.md', 'loose/Four.md'].map(vault))).toEqual(['breaks', undefined, 'joined', 'breaks', undefined]);
    // Settings outside the folder aren't read.
    expect(await vault('far/Five.md')).toBe('breaks');
  });

  it('says whether a path is a file in the folder, and no for one outside it', async () => {
    const { deps } = setup();
    const there = (p: unknown) => fileExists(deps, { threadId: 's', path: p });
    expect(await Promise.all(['a.txt', 'src', 'gone.md', '../secret.txt', 'link.txt', 7].map(there))).toEqual([true, false, false, false, false, false]);
  });
});

describe('a file that changes on disk while it is open in the editor', () => {
  it('never leaves more selected than there was', () => {
    const was = 'one\ntwo\nthree\nfour\n';
    const after = (now: string, anchor: number, head = anchor) => {
      const open = EditorState.create({ doc: was, selection: { anchor, head } });
      const state = open.update(readAgain(open, now)).state;
      expect(state.doc.toString()).toBe(now);
      const { main } = state.selection;
      return `${now.slice(0, main.from).split('\n').pop()}[${now.slice(main.from, main.to)}]`;
    };
    // "three" is selected.
    const select = (now: string) => after(now, 8, 13);
    expect(select('zero\none\ntwo\nthree\nfour\n')).toBe('[three]');
    expect(select('one\ntwo\nthree\nfour\nfive\n')).toBe('[three]');
    // Changed above and below it, or itself: a cursor where its end was.
    expect(select('ONE\ntwo\nthree\nFOUR\n')).toBe('three[]');
    expect(select('one\ntwo\n3\nfour\n')).toBe('3[]');
    expect(select('')).toBe('[]');
    // Changed right above it, and right after it.
    expect(select('one\ntwo\nnew\nthree\nfour\n')).toBe('[three]');
    expect(select('one\ntwo\nthree more\nfour\n')).toBe('[three]');
    // Selected around the change: it stays selected, unless more text came in.
    expect(after('one\n2\nthree\nfour\n', 0, 13)).toBe('[one\n2\nthree]');
    expect(after('one\ntwo\nand\nmany\nmore\nthree\nfour\n', 0, 13)).toBe('and[]');
    // A cursor keeps its line, also at its end, and at the start of the one below.
    expect(after('one\nthree\nfour\n', 8)).toBe('[]');
    expect(after('ONE\ntwo\nthree\nFOUR\nfive\n', 18)).toBe('FOUR[]');
    expect(after('ONE\ntwo\nthree\nFOUR\n', 5)).toBe('t[]');
  });
});

describe('pictures and other files in a note', () => {
  const PNG = Buffer.from('89504e470d0a1a0a0000', 'hex');

  it('hands the window a picture by what it holds, not by its name, and only from inside the folder', async () => {
    const { deps, folder } = setup();
    const add = (name: string, bytes: Buffer | string) => writeFileSync(path.join(folder, name), bytes);
    add('a.png', PNG);
    add('photo.png', Buffer.from('ffd8ffe000', 'hex'));
    add('drawing.png', '<svg xmlns="http://www.w3.org/2000/svg"/>');
    add('page.png', '<html></html>');
    add('empty.png', '');
    writeFileSync(path.join(folder, '..', 'secret.png'), PNG);
    symlinkSync(path.join(folder, '..', 'secret.png'), path.join(folder, 'out.png'));
    const at = (p: string) => pictureAt(deps, { threadId: 's', path: p });
    const bytes = (p: string) => pictureBytes(deps, new URLSearchParams({ thread: 's', path: p, v: '1' }));
    expect(await bytes('a.png')).toEqual({ type: 'image/png', bytes: PNG });
    expect((await bytes('photo.png'))?.type).toBe('image/jpeg');
    for (const p of ['drawing.png', 'page.png', 'empty.png']) {
      expect(await at(p), p).toMatchObject({ version: expect.any(String), problem: 'notPicture' });
      expect(await bytes(p), p).toBeNull();
    }
    for (const p of ['gone.png', 'src', '../secret.png', 'out.png']) {
      expect(await at(p), p).toEqual({ version: null, problem: 'missing' });
      expect(await bytes(p), p).toBeNull();
    }
    expect(await pictureBytes(deps, new URLSearchParams())).toBeNull();
  });

  it('tells a changed picture from the one before, and one too large or not read just now from one that is gone', async () => {
    const { deps, folder } = setup();
    writeFileSync(path.join(folder, 'a.png'), PNG);
    let away = false;
    const asked: string[] = [];
    const told: FilesDeps = {
      ...deps,
      request: async (method, params) => {
        asked.push(method);
        if (away) throw new Error('Koda is not connected');
        return deps.request(method, params);
      },
    };
    const at = () => pictureAt(told, { threadId: 's', path: 'a.png' });
    const before = await at();
    utimesSync(path.join(folder, 'a.png'), 1, 1);
    const after = await at();
    expect([before.problem, after.problem]).toEqual([undefined, undefined]);
    expect(after.version).not.toBe(before.version);
    away = true;
    expect(await at()).toEqual({ version: null, problem: 'unread' });
    away = false;
    // The server's connection carries no picture: replies and approvals wait behind what it carries.
    expect(await pictureBytes(told, new URLSearchParams({ thread: 's', path: 'a.png' }))).not.toBeNull();
    expect(asked).not.toContain('fs/readFile');
    truncateSync(path.join(folder, 'a.png'), MAX_PICTURE_BYTES + 1);
    // Its state too, to see it change.
    expect(await at()).toMatchObject({ version: expect.any(String), problem: 'tooLarge' });
    expect(await pictureBytes(told, new URLSearchParams({ thread: 's', path: 'a.png' }))).toBeNull();
  });

  it("shows nothing that takes the file's place after the check, and waits for no pipe", async () => {
    const { deps, folder } = setup();
    const file = path.join(folder, 'a.png');
    writeFileSync(path.join(folder, '..', 'secret.png'), PNG);
    mkdirSync(path.join(folder, '..', 'outside'));
    writeFileSync(path.join(folder, '..', 'outside', 'a.png'), PNG);
    const swaps: Record<string, () => void> = {
      pipe: () => execFileSync('mkfifo', [file]),
      link: () => symlinkSync(path.join(folder, '..', 'secret.png'), file),
      folder: () => mkdirSync(file),
      large: () => (writeFileSync(file, PNG), truncateSync(file, MAX_PICTURE_BYTES + 1)),
    };
    for (const [name, swap] of Object.entries(swaps)) {
      const swapped = (at: string, change: () => void): FilesDeps => ({
        ...deps,
        // As the check ends, which is the last to resolve the path.
        realpath: async (p) => {
          const real = realpathSync(p);
          if (p === at) change();
          return real;
        },
      });
      for (const ask of [pictureAt, (d: FilesDeps, s: unknown) => pictureBytes(d, new URLSearchParams({ thread: 's', path: (s as { path: string }).path }))]) {
        rmSync(file, { recursive: true, force: true });
        writeFileSync(file, PNG);
        const answer = await ask(swapped(file, () => (rmSync(file), swap())), { threadId: 's', path: 'a.png' });
        expect(answer === null || 'problem' in answer, name).toBe(true);
      }
    }
    // The folder it is in, too.
    mkdirSync(path.join(folder, 'in'));
    writeFileSync(path.join(folder, 'in', 'a.png'), PNG);
    const inner = path.join(folder, 'in', 'a.png');
    const moved: FilesDeps = {
      ...deps,
      realpath: async (p) => {
        const real = realpathSync(p);
        if (p === inner) {
          rmSync(path.join(folder, 'in'), { recursive: true });
          symlinkSync(path.join(folder, '..', 'outside'), path.join(folder, 'in'));
        }
        return real;
      },
    };
    expect(await pictureBytes(moved, new URLSearchParams({ thread: 's', path: 'in/a.png' }))).toBeNull();
  });

  it('reads two pictures at a time, and goes on after one that fails', async () => {
    const { deps, folder } = setup();
    writeFileSync(path.join(folder, 'a.png'), PNG);
    let now = 0;
    let most = 0;
    const counted: FilesDeps = {
      ...deps,
      request: async (method, params) => {
        if (method !== 'thread/read') return deps.request(method, params);
        most = Math.max(most, ++now);
        await new Promise((resolve) => setTimeout(resolve, 1));
        now--;
        return deps.request(method, params);
      },
    };
    const all = await Promise.all(['a.png', 'gone.png', 'a.png', 'gone.png', 'a.png', 'a.png'].map((p) => pictureBytes(counted, new URLSearchParams({ thread: 's', path: p }))));
    expect(all.map((p) => p?.type ?? null)).toEqual(['image/png', null, 'image/png', null, 'image/png', 'image/png']);
    expect(most).toBeLessThanOrEqual(2);
  });

  it('opens a document in its app, and shows in Finder what may be a program, also behind a link', async () => {
    const { deps, folder } = setup();
    const done: string[] = [];
    const opening: FilesDeps = { ...deps, openFile: async (f) => (done.push(`open ${path.basename(f)}`), !f.endsWith('.odt')), showFile: (f) => void done.push(`show ${path.basename(f)}`) };
    for (const name of ['report.PDF', 'run.command', 'tool.app.sh', 'page.html', 'none', 'no-app.odt']) writeFileSync(path.join(folder, name), 'x');
    mkdirSync(path.join(folder, 'folder.pdf'));
    symlinkSync(path.join(folder, 'run.command'), path.join(folder, 'invoice.pdf'));
    const open = (p: string) => openOutside(opening, { threadId: 's', path: p });
    expect(await open('report.PDF')).toBe('opened');
    for (const p of ['run.command', 'tool.app.sh', 'page.html', 'none', 'folder.pdf', 'invoice.pdf']) expect(await open(p), p).toBe('shown');
    expect(done).toEqual(['open report.PDF', 'show run.command', 'show tool.app.sh', 'show page.html', 'show none', 'show folder.pdf', 'show run.command']);
    await expect(open('../secret.txt')).rejects.toThrow(/refused/);
    await expect(open('link.txt')).rejects.toThrow(/refused/);
    expect(done).toHaveLength(7);
    // No app for it here: Finder.
    expect(await open('no-app.odt')).toBe('shown');
  });

  it('has macOS choose the app by the ending alone: the file may name another', async () => {
    const calls: Array<[string, string[]]> = [];
    const runs = (app: string): Run => async (program, args) => (calls.push([program, args]), program.endsWith('osascript') ? `${app}\n` : '');
    expect(await openByKind('/p/-Report.PDF', runs('/System/Applications/Preview.app'))).toBe(true);
    expect(calls[0][0]).toBe('/usr/bin/osascript');
    expect(calls[0][1].at(-1)).toBe('pdf');
    expect(calls[0][1].join(' ')).not.toContain('Report');
    expect(calls[1]).toEqual(['/usr/bin/open', ['-a', '/System/Applications/Preview.app', '/p/-Report.PDF']]);
    // None, or one that isn't where apps are installed: not opened.
    for (const app of ['', '/p/Evil.app', '/Applications/../p/Evil.app', '/Users/me/Applications/x.app', '/System/Volumes/Data/p/Evil.app']) {
      calls.length = 0;
      expect(await openByKind('/p/a.odt', runs(app)), app).toBe(false);
      expect(calls).toHaveLength(1);
    }
  });

  it.runIf(process.platform === 'darwin')('finds the app for a PDF on this Mac, and none for an ending nobody has', async () => {
    // What it says, wherever that app is on this Mac.
    const said: string[] = [];
    const runs: Run = async (program, args) => (said.push((await run(program, args)).trim()), said.at(-1)!);
    await appFor('pdf', runs);
    await appFor('nobody-has-this', runs);
    expect(said).toEqual([expect.stringMatching(/^\/.*\.app$/), '']);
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
