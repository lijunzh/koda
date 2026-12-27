// The Files pane's reads and writes, as Claude Code's desktop app has a
// file tree and editor beside the thread. Koda's server does them with
// Codex's `fs/*`, as the user; the main process lets the page name only a
// thread and a path inside its folder, which it checks after following
// links, so the page can't reach a file outside the folder the thread
// works in. Pictures (`pictureBytes`) and the names of a vault's files
// (`noteNames`) it reads itself, past the same check.
import { constants } from 'node:fs';
import { type FileHandle, lstat, open, readdir, readlink, realpath, stat } from 'node:fs/promises';
import path from 'node:path';
import { isMarkdown, opensOutside } from '../openedFiles';
import { folderFor, type FolderDeps } from './folders';

/** Files larger than this open read-only as "too large". */
export const MAX_EDIT_BYTES = 2 * 1024 * 1024;

export interface FileEntry {
  name: string;
  /** Its path in the folder, with `/`. */
  path: string;
  kind: 'dir' | 'file';
}

export interface OpenedFile {
  path: string;
  text: string;
  /** Not text (it has a NUL byte), or larger than [`MAX_EDIT_BYTES`]: shown, not edited. */
  readOnly: 'binary' | 'tooLarge' | null;
  /** For a note in an Obsidian vault: what its lines' ends are on the page. */
  vault?: Vault;
}

/** Obsidian draws a line's end as one, unless its vault is set to "Strict line breaks": then, as Markdown has it, it joins the lines. */
export type Vault = 'breaks' | 'joined';

export interface FilesDeps extends FolderDeps {
  /** Open a file in the app the computer has for its kind; false when it has none. */
  openFile?(file: string): Promise<boolean>;
  /** Show it in Finder, not opened. */
  showFile?(file: string): void;
  /** The real path of `p`, links followed (rejects if it doesn't exist). */
  realpath?(p: string): Promise<string>;
}

/** `rel` as a relative path with `/`, refused when it climbs out or is absolute. */
export function relative(rel: unknown): string {
  if (typeof rel !== 'string') throw new Error('refused: a path is text');
  if (path.isAbsolute(rel) || rel.includes('\0')) throw new Error('refused: a path in the folder, relative to it');
  const normal = path.posix.normalize(rel.replaceAll('\\', '/'));
  if (normal === '..' || normal.startsWith('../')) throw new Error('refused: the path leaves the folder');
  return normal === '.' ? '' : normal;
}

/** Refuse to make a file at `full`, which can't be resolved, when a link is there: the write would follow it and make the file it names. */
export async function refuseDangling(full: string): Promise<void> {
  if (await lstat(full).then(() => true, () => false)) throw new Error('refused: a link whose file is missing');
}

/** The absolute path of `rel` in the thread's folder, after following links; refused outside it. */
export async function inside(deps: FilesDeps, sent: unknown, field: 'path' | 'dir', mustExist: boolean): Promise<{ folder: string; full: string; rel: string }> {
  const s = sent as Record<string, unknown> | null;
  return within(deps, await threadRoot(deps, s?.threadId), s?.[field] ?? '', mustExist);
}

/** The thread's folder, links followed. */
async function threadRoot(deps: FilesDeps, threadId: unknown): Promise<string> {
  return (deps.realpath ?? realpath)(await folderFor(deps, { threadId, folder: 'project' }));
}

/**
 * `sent` below `root`, a thread's folder: the one check that every file and
 * folder the page names passes before anything is asked or read of it.
 */
async function within(deps: FilesDeps, root: string, sent: unknown, mustExist: boolean): Promise<{ folder: string; full: string; rel: string }> {
  const real = deps.realpath ?? realpath;
  const rel = relative(sent);
  const full = path.join(root, rel);
  // A file being made: its folder must be inside.
  const resolved = await real(full).catch(async (e) => {
    if (mustExist) throw e;
    await refuseDangling(full);
    return path.join(await real(path.dirname(full)), path.basename(full));
  });
  if (resolved !== root && !resolved.startsWith(root + path.sep)) throw new Error('refused: the path leads out of the folder');
  return { folder: root, full: resolved, rel };
}

/** What the folder at `full`, checked by the caller, has in it. */
async function entriesOf(deps: FilesDeps, full: string): Promise<Array<{ fileName: string; isDirectory: boolean; isFile: boolean }>> {
  const answer = (await deps.request('fs/readDirectory', { path: full })) as {
    entries: Array<{ fileName: string; isDirectory: boolean; isFile: boolean }>;
  };
  return answer.entries;
}

/** A folder's entries in the thread's folder: folders first, then files, each by name. */
export async function listFolder(deps: FilesDeps, sent: unknown): Promise<FileEntry[]> {
  const { full, rel } = await inside(deps, sent, 'dir', true);
  return (await entriesOf(deps, full))
    .filter((e) => e.isDirectory || e.isFile)
    .map((e): FileEntry => ({ name: e.fileName, path: rel ? `${rel}/${e.fileName}` : e.fileName, kind: e.isDirectory ? 'dir' : 'file' }))
    .sort((a, b) => (a.kind === b.kind ? a.name.localeCompare(b.name) : a.kind === 'dir' ? -1 : 1));
}

/** Whether a path the page found in a text is a file in the thread's folder. */
export async function fileExists(deps: FilesDeps, sent: unknown): Promise<boolean> {
  try {
    const { full } = await inside(deps, sent, 'path', true);
    return ((await deps.request('fs/getMetadata', { path: full })) as { isFile: boolean }).isFile;
  } catch {
    // Not there, or not inside the folder: no file to open.
    return false;
  }
}

/** Pictures larger than this aren't drawn. */
export const MAX_PICTURE_BYTES = 30 * 1024 * 1024;

/**
 * What a picture is, by how it begins: a name can say anything. An SVG isn't
 * one here: it is a program of a kind, and a small one can keep the window
 * busy for hours.
 */
function pictureType(bytes: Buffer): string | null {
  const at = (from: number, text: string) => bytes.subarray(from, from + text.length).toString('latin1') === text;
  if (at(0, '\x89PNG\r\n\x1a\n')) return 'image/png';
  if (at(0, '\xff\xd8\xff')) return 'image/jpeg';
  if (at(0, 'GIF87a') || at(0, 'GIF89a')) return 'image/gif';
  if (at(0, 'RIFF') && at(8, 'WEBP')) return 'image/webp';
  if (at(4, 'ftypavif') || at(4, 'ftypavis')) return 'image/avif';
  if (at(0, 'BM')) return 'image/bmp';
  return null;
}

/** A picture in the thread's folder: which state of it there is, and why it can't be drawn if it can't. */
export type Picture = { version: string | null; problem?: 'missing' | 'tooLarge' | 'unread' | 'notPicture' };

/**
 * Doesn't wait for a pipe's other end, and follows no link: on macOS none
 * anywhere in the path (`O_NOFOLLOW_ANY`, which Node has no name for),
 * elsewhere not at its end.
 */
const PLAIN = constants.O_RDONLY | (constants.O_NONBLOCK ?? 0) | (process.platform === 'darwin' ? 0x20000000 : (constants.O_NOFOLLOW ?? 0));

/** Whether `file`, opened by the path `full`, is what stands there with no link on the way. */
async function openedAt(file: FileHandle, full: string): Promise<boolean> {
  // `open` saw to it.
  if (process.platform === 'darwin') return true;
  // Where the kernel has the opened file, whatever the path leads to by now.
  if (process.platform === 'linux') return (await readlink(`/proc/self/fd/${file.fd}`)) === full;
  const [opened, now, there] = await Promise.all([file.stat(), realpath(full), lstat(full)]);
  return now === full && there.ino === opened.ino && there.dev === opened.dev;
}

/**
 * The state of the file at `full`, which `within` found, and its bytes up to
 * `most`, none if it is larger than `limit`. A command can put something else
 * or a folder above it in its place after that check (a pipe, a link that
 * leads out, a larger file), so all that is said here is of the file as
 * opened, by a path without links. Null when it isn't such a file.
 */
async function readChecked(full: string, most: number, limit: number): Promise<{ version: string; large: boolean; bytes: Buffer } | null> {
  const file = await open(full, PLAIN);
  try {
    const opened = await file.stat();
    if (!opened.isFile() || !(await openedAt(file, full))) return null;
    const version = `${Math.round(opened.mtimeMs)}-${opened.size}`;
    if (opened.size > limit) return { version, large: true, bytes: Buffer.alloc(0) };
    // As large as it was then: one still being written ends there.
    const bytes = Buffer.alloc(Math.min(most, opened.size));
    let read = 0;
    while (read < bytes.length) {
      const { bytesRead } = await file.read(bytes, read, bytes.length - read, read);
      if (!bytesRead) break;
      read += bytesRead;
    }
    return { version, large: false, bytes: bytes.subarray(0, read) };
  } finally {
    await file.close();
  }
}

/** What is at a path in the thread's folder, for the page to draw as a picture (`pictureBytes`). */
export async function pictureAt(deps: FilesDeps, sent: unknown): Promise<Picture> {
  try {
    const { full } = await inside(deps, sent, 'path', true);
    const file = await readChecked(full, 32, MAX_PICTURE_BYTES);
    if (!file) return { version: null, problem: 'missing' };
    const { version, large, bytes } = file;
    if (large) return { version, problem: 'tooLarge' };
    return pictureType(bytes) ? { version } : { version, problem: 'notPicture' };
  } catch (e) {
    // Any other: the server is away for a moment, or the file can't be read.
    return { version: null, problem: /ENOENT|ENOTDIR|ELOOP|refused/.test((e as Error).message) ? 'missing' : 'unread' };
  }
}

/** Reads one after another, two at a time: a note can have many large pictures. */
const PICTURES_AT_ONCE = 2;
let reading = 0;
const waiting: Array<() => void> = [];

/**
 * The picture that the page's address `/picture?thread=…&path=…` names, which
 * the window asks for as it draws; null when there is none. It goes to the
 * window only, never to the model. Read here and not by Koda's server, whose
 * one connection the replies and approvals share.
 */
export async function pictureBytes(deps: FilesDeps, query: URLSearchParams): Promise<{ type: string; bytes: Buffer } | null> {
  if (reading >= PICTURES_AT_ONCE) await new Promise<void>((resolve) => waiting.push(resolve));
  else reading++;
  try {
    const { full } = await inside(deps, { threadId: query.get('thread'), path: query.get('path') }, 'path', true);
    const file = await readChecked(full, MAX_PICTURE_BYTES, MAX_PICTURE_BYTES);
    const type = file && pictureType(file.bytes);
    return file && type ? { type, bytes: file.bytes } : null;
  } catch {
    // Gone since, or out of the folder.
    return null;
  } finally {
    const next = waiting.shift();
    // Its place goes to the next one.
    if (next) next();
    else reading--;
  }
}

/** Open a file of the thread's folder in its own app, or show it in Finder: which of the two it was. */
export async function openOutside(deps: FilesDeps, sent: unknown): Promise<'opened' | 'shown'> {
  const { full } = await inside(deps, sent, 'path', true);
  const meta = (await deps.request('fs/getMetadata', { path: full })) as { isFile: boolean };
  // By where a link leads, not by the link's name.
  if (meta.isFile && opensOutside(full) && (await deps.openFile?.(full))) return 'opened';
  deps.showFile?.(full);
  return 'shown';
}

/**
 * What the folder at `full`, checked by the caller, has in it, read here: a
 * vault has thousands of folders, and the server's one connection carries the
 * replies and approvals too.
 */
async function entriesHere(full: string): ReturnType<typeof entriesOf> {
  return Promise.all(
    (await readdir(full, { withFileTypes: true })).map(async (e) => {
      // As the server says: of a link, what it leads to.
      const kind = e.isSymbolicLink() ? await stat(path.join(full, e.name)).catch(() => e) : e;
      return { fileName: e.name, isDirectory: kind.isDirectory(), isFile: kind.isFile() };
    }),
  );
}

/** The files a note's links can name. */
export interface NoteNames {
  /** The folder they are in, relative to the thread's: '' for that one. */
  root: string;
  /** Their paths, relative to the thread's folder. */
  files: string[];
  /** Whether these are all of them: past [`MAX_NOTE_FOLDERS`] the rest isn't looked at. */
  all: boolean;
}

const MAX_NOTE_FOLDERS = 2_000;
/** How many folders are read at once. */
const NOTE_FOLDERS_AT_ONCE = 16;
/** Where a repository keeps what it installs and builds: no notes, and most of its folders. */
const NOT_NOTES = new Set(['node_modules', 'target']);

/**
 * The files that a link in the note at `path` can name, for `[[links]]`: those
 * of the Obsidian vault the note is in, as Obsidian looks for them; without a
 * vault, of its repository, or else of the thread's folder. Never of a folder
 * above the thread's. Hidden folders are left out, as Obsidian leaves them.
 */
export async function noteNames(deps: FilesDeps, sent: unknown): Promise<NoteNames> {
  const { threadId, path: note } = (sent ?? {}) as Record<string, unknown>;
  const top = await threadRoot(deps, threadId);
  const read = async (dir: string) => {
    const { full } = await within(deps, top, dir, true);
    return { full, entries: await entriesHere(full) };
  };
  let root = '';
  let vault = false;
  let repository: string | null = null;
  for (let dir = path.posix.dirname(relative(note)); ; dir = path.posix.dirname(dir)) {
    const at = dir === '.' ? '' : dir;
    const { entries } = await read(at);
    if (entries.some((e) => e.fileName === '.obsidian' && e.isDirectory)) {
      root = at;
      vault = true;
      break;
    }
    // A worktree's `.git` is a file.
    if (repository === null && entries.some((e) => e.fileName === '.git')) repository = at;
    if (at === '') break;
  }
  if (!vault) root = repository ?? '';

  const files: string[] = [];
  const seen = new Set<string>();
  let waiting = [root];
  while (waiting.length && seen.size < MAX_NOTE_FOLDERS) {
    const now = waiting.slice(0, NOTE_FOLDERS_AT_ONCE);
    waiting = waiting.slice(NOTE_FOLDERS_AT_ONCE);
    // A folder that can't be read, or a link that leads out, has nothing to name.
    const found = await Promise.all(now.map((dir) => read(dir).then((r) => ({ dir, ...r }), () => null)));
    for (const folder of found) {
      // Once, when a link leads back to it.
      if (!folder || seen.has(folder.full)) continue;
      seen.add(folder.full);
      for (const e of folder.entries) {
        const file = folder.dir ? `${folder.dir}/${e.fileName}` : e.fileName;
        if (e.isFile) files.push(file);
        else if (e.isDirectory && !e.fileName.startsWith('.') && (vault || !NOT_NOTES.has(e.fileName))) waiting.push(file);
      }
    }
  }
  return { root, files, all: waiting.length === 0 };
}

/** A file in the thread's folder, as text when it is. */
export async function readFileIn(deps: FilesDeps, sent: unknown): Promise<OpenedFile> {
  const { folder, full, rel } = await inside(deps, sent, 'path', true);
  const file = await readText(deps, full, rel);
  const vault = isMarkdown(rel) ? await vaultOf(deps, folder, rel) : undefined;
  return vault ? { ...file, vault } : file;
}

/** An Obsidian vault's settings are smaller than this. */
const MAX_SETTINGS_BYTES = 1024 * 1024;

/**
 * How the vault that the note `rel` is in, below the thread's folder `root`,
 * has its lines; undefined without one. A vault around that folder isn't seen.
 */
async function vaultOf(deps: FilesDeps, root: string, rel: string): Promise<Vault | undefined> {
  for (let dir = rel; dir; ) {
    dir = dir.includes('/') ? dir.slice(0, dir.lastIndexOf('/')) : '';
    const settings = dir ? `${dir}/.obsidian` : '.obsidian';
    // Itself it may lead anywhere, as to settings that vaults share; what is in it is then not read.
    if (!(await stat(path.join(root, settings)).then((s) => s.isDirectory(), () => false))) continue;
    try {
      const { full } = await within(deps, root, `${settings}/app.json`, true);
      const read = await readChecked(full, MAX_SETTINGS_BYTES, MAX_SETTINGS_BYTES);
      return (JSON.parse(read!.bytes.toString('utf8')) as { strictLineBreaks?: unknown }).strictLineBreaks === true ? 'joined' : 'breaks';
    } catch {
      // None, or not to be read: Obsidian's default.
      return 'breaks';
    }
  }
  return undefined;
}

/** The file at `full`, checked by the caller, as the pane shows `rel`. */
export async function readText(deps: Pick<FilesDeps, 'request'>, full: string, rel: string): Promise<OpenedFile> {
  const meta = (await deps.request('fs/getMetadata', { path: full })) as { isFile: boolean; sizeBytes?: number };
  if (!meta.isFile) throw new Error('refused: not a file');
  if ((meta.sizeBytes ?? 0) > MAX_EDIT_BYTES) return { path: rel, text: '', readOnly: 'tooLarge' };
  const answer = (await deps.request('fs/readFile', { path: full })) as { dataBase64: string };
  const bytes = Buffer.from(answer.dataBase64, 'base64');
  if (bytes.subarray(0, 8192).includes(0)) return { path: rel, text: '', readOnly: 'binary' };
  const text = bytes.toString('utf8');
  // Another encoding's bytes don't come back from the text: saved, each would be gone for good.
  return { path: rel, text, readOnly: Buffer.from(text, 'utf8').equals(bytes) ? null : 'binary' };
}

/**
 * Save a file in the thread's folder. With `base`, the text the edits were
 * made against, only while the file still has it: false, and nothing
 * written, when the model or a command changed it meanwhile (or it went),
 * so the pane can ask, as Claude Code's warns that the file changed on disk.
 * Codex's `fs/writeFile` has no condition, so this reads first.
 */
export async function writeFileIn(deps: FilesDeps, sent: unknown): Promise<boolean> {
  const { text, base } = (sent ?? {}) as { text?: unknown; base?: unknown };
  if (typeof text !== 'string') throw new Error('refused: a file is saved as text');
  if (base !== undefined && typeof base !== 'string') throw new Error('refused: the text the edits were made against is text');
  const { full } = await inside(deps, sent, 'path', false);
  return saveText(deps, full, text, base);
}

/** Write `text` to `full`, checked by the caller; with `base`, only while the file still has it (null: while there is none). */
export async function saveText(deps: Pick<FilesDeps, 'request'>, full: string, text: string, base?: string | null): Promise<boolean> {
  if (base !== undefined) {
    const now = await deps.request('fs/readFile', { path: full }).then(
      (answer) => Buffer.from((answer as { dataBase64: string }).dataBase64, 'base64').toString('utf8'),
      () => null,
    );
    if (now !== base) return false;
  }
  await deps.request('fs/writeFile', { path: full, dataBase64: Buffer.from(text, 'utf8').toString('base64') });
  return true;
}

/**
 * The Files pane's watches, as Codex's `fs/watch`: a folder shown in the tree
 * or the file open, so the pane shows what the model or a command changed.
 * The page names a thread and a path inside its folder; the server's
 * `fs/changed` comes to the page with the watch's id, which this makes. The
 * page may unwatch only an id made here.
 */
export class FileWatches {
  private readonly ids = new Set<string>();
  private next = 1;

  async watch(deps: FilesDeps, sent: unknown): Promise<string> {
    const { full } = await inside(deps, sent, 'path', true);
    const watchId = `files-${this.next++}`;
    await deps.request('fs/watch', { watchId, path: full });
    this.ids.add(watchId);
    return watchId;
  }

  /** Stop every watch: the page that made them is gone (`page-reset.ts`). */
  async clear(deps: FilesDeps): Promise<void> {
    const ids = [...this.ids];
    this.ids.clear();
    await Promise.allSettled(ids.map((watchId) => deps.request('fs/unwatch', { watchId })));
  }

  async unwatch(deps: FilesDeps, watchId: unknown): Promise<void> {
    if (typeof watchId !== 'string' || !this.ids.has(watchId)) throw new Error('refused: not a watch this window made');
    this.ids.delete(watchId);
    await deps.request('fs/unwatch', { watchId });
  }
}
