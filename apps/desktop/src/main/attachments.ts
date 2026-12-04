// Files attached to a prompt, as Claude Code's desktop app attaches them: the
// "+" button's "Add files or photos", a file dropped on the prompt box, an
// image pasted into it, and `@` with a file the search found. The server
// reads an attached file on this computer and sends it to the model (an
// image or a PDF as one, a text file as the Read tool returns it, a folder as
// its listing), so a page that could attach any path could send any file the
// user can read to a remote model. The page attaches only paths the main
// process handed it here: picked in the system's dialog, dropped on the
// window (the preload reads a dropped file's path, which the page can't make
// up), pasted and saved by the main process, or found by a search of the
// session's folder, or sent in a transcript (`vouchImagesIn`). `relay.ts`
// refuses a prompt that names any other.
import { randomUUID } from 'node:crypto';
import path from 'node:path';

/** What the page shows for an attachment, and sends as one input part. */
export interface Attachment {
  /** Where it is on this computer, absolute: what the prompt sends. */
  path: string;
  /** Its file name, what the chip shows. */
  name: string;
  /** An image goes as `localImage`; anything else as a `mention`. */
  kind: 'image' | 'file' | 'folder';
}

/** A file the search found, ready to attach. */
export interface FoundFile extends Attachment {
  /** Its path below the session's folder, what `@` puts in the text. */
  relative: string;
  /** The positions in `relative` that match the query, for highlighting. */
  indices: number[];
}

/** What these actions need from the system and the server. */
export interface AttachmentDeps {
  request(method: string, params: unknown): Promise<unknown>;
  /** The files the user picked in the system's dialog; none if they cancelled. */
  pickFiles(): Promise<string[]>;
  /** Whether `p` is a file (`file`), a folder (`folder`), or neither (`null`). */
  kindOf(p: string): Promise<'file' | 'folder' | null>;
  /** Write `bytes` to a new file `p` only the user can read. */
  writeFile(p: string, bytes: Uint8Array): Promise<void>;
  /** The folder pasted images are saved in. */
  pasteFolder: string;
  /** A small picture of image file `p`, as a data URL; null if it can't be read. */
  thumbnail(p: string): Promise<string | null>;
}

/** The paths handed to the page, which a prompt may attach. */
export class Vouched {
  private readonly paths = new Set<string>();

  add(p: string): void {
    this.paths.add(p);
  }

  has(p: unknown): p is string {
    return typeof p === 'string' && this.paths.has(p);
  }
}

/** The image types a pasted image may be, and the files the server reads as one. */
const IMAGE_TYPES: Record<string, string> = {
  'image/png': 'png',
  'image/jpeg': 'jpg',
  'image/gif': 'gif',
  'image/webp': 'webp',
};
const IMAGE_EXTENSIONS = new Set(['.png', '.jpg', '.jpeg', '.gif', '.webp']);

/** The most a pasted image may be. The server scales what it sends down further. */
export const MAX_PASTE_BYTES = 20 * 1024 * 1024;

/** How many files one pick, drop or paste may bring. */
const MAX_FILES = 20;

async function attachment(deps: AttachmentDeps, vouched: Vouched, p: string): Promise<Attachment | null> {
  if (!path.isAbsolute(p)) return null;
  const kind = await deps.kindOf(p);
  if (!kind) return null;
  vouched.add(p);
  const image = kind === 'file' && IMAGE_EXTENSIONS.has(path.extname(p).toLowerCase());
  return { path: p, name: path.basename(p), kind: image ? 'image' : kind };
}

async function attachAll(deps: AttachmentDeps, vouched: Vouched, paths: readonly string[]): Promise<Attachment[]> {
  const found: Attachment[] = [];
  for (const p of paths.slice(0, MAX_FILES)) {
    const one = await attachment(deps, vouched, p);
    if (one) found.push(one);
  }
  return found;
}

/** Ask the user for files in the system's dialog. */
export async function pickFiles(deps: AttachmentDeps, vouched: Vouched): Promise<Attachment[]> {
  return attachAll(deps, vouched, await deps.pickFiles());
}

/**
 * Files dropped on the window. The preload reads their paths from the
 * dropped `File`s (`webUtils.getPathForFile`), which have one only when the
 * system put them there; a path that isn't a file or folder is dropped.
 */
export async function droppedFiles(deps: AttachmentDeps, vouched: Vouched, sent: unknown): Promise<Attachment[]> {
  if (!Array.isArray(sent)) throw new Error('refused: a list of dropped files');
  return attachAll(
    deps,
    vouched,
    sent.filter((p): p is string => typeof p === 'string' && p !== ''),
  );
}

/** An image pasted into the prompt box, saved where the server can read it. */
export async function pastedImage(deps: AttachmentDeps, vouched: Vouched, sent: unknown): Promise<Attachment> {
  const { type, bytes } = (sent ?? {}) as Record<string, unknown>;
  const extension = typeof type === 'string' ? IMAGE_TYPES[type] : undefined;
  if (!extension) throw new Error('refused: a PNG, JPEG, GIF or WebP image');
  if (!(bytes instanceof Uint8Array) || bytes.length === 0) throw new Error('refused: the image');
  if (bytes.length > MAX_PASTE_BYTES) throw new Error('refused: an image of at most 20 MB');
  const p = path.join(deps.pasteFolder, `pasted-${randomUUID()}.${extension}`);
  await deps.writeFile(p, bytes);
  vouched.add(p);
  return { path: p, name: 'Pasted image', kind: 'image' };
}

/**
 * Vouches the images a user message in a server answer or notification
 * carries, so a session restored after a restart can show their thumbnails.
 * The server read them from the transcript; the page never names them.
 */
export function vouchImagesIn(vouched: Vouched, value: unknown): void {
  if (Array.isArray(value)) {
    for (const item of value) vouchImagesIn(vouched, item);
  } else if (value && typeof value === 'object') {
    const item = value as Record<string, unknown>;
    if (item.type === 'userMessage' && Array.isArray(item.content)) {
      for (const part of item.content) {
        const image = (part ?? {}) as Record<string, unknown>;
        if (image.type === 'localImage' && typeof image.path === 'string') vouched.add(image.path);
      }
    }
    for (const child of Object.values(item)) vouchImagesIn(vouched, child);
  }
}

/** The longest side of a thumbnail, in pixels: twice what a chip shows. */
export const THUMBNAIL_SIZE = 96;

/**
 * A small picture of an attached image, for its chip. Only of an image the
 * page may attach: the page could send that one to the model anyway.
 */
export async function thumbnail(deps: AttachmentDeps, vouched: Vouched, sent: unknown): Promise<string | null> {
  if (!vouched.has(sent)) throw new Error('refused: an attached image');
  if (!IMAGE_EXTENSIONS.has(path.extname(sent).toLowerCase())) throw new Error('refused: an image');
  return deps.thumbnail(sent);
}

/** The folder a search for `@` looks in: an open session's, or a new one's. */
async function searchRoot(deps: AttachmentDeps, sent: Record<string, unknown>, known: ReadonlySet<string>): Promise<string> {
  const { sessionId, folder } = sent;
  if (typeof sessionId === 'string' && sessionId) {
    const answer = (await deps.request('session/read', { sessionId })) as { session?: { cwd?: unknown } } | null;
    const cwd = answer?.session?.cwd;
    if (typeof cwd === 'string' && path.isAbsolute(cwd)) return cwd;
    throw new Error('refused: the session has no folder');
  }
  // A new session's folder: one the user picked, or one that has a session,
  // as `startSession` takes.
  if (typeof folder === 'string' && path.isAbsolute(folder)) {
    if (known.has(folder)) return folder;
    const listed = (await deps.request('session/list', { cwd: folder, limit: 1 })) as { data?: unknown[] };
    if (listed.data?.length) return folder;
  }
  throw new Error('refused: a session, or a folder the user picked');
}

interface SearchAnswer {
  files?: Array<{ path: string; match_type: string; file_name: string; indices?: number[] | null }>;
}

/**
 * Files and folders below the session's folder whose paths match `query`,
 * best first, as `@` lists them. The server's `fuzzyFileSearch`, which
 * Codex's `@` uses; one search per prompt box, so a newer one cancels the last.
 */
export async function searchFiles(
  deps: AttachmentDeps,
  vouched: Vouched,
  known: ReadonlySet<string>,
  sent: unknown,
): Promise<FoundFile[]> {
  const params = (sent ?? {}) as Record<string, unknown>;
  const { query, box } = params;
  if (typeof query !== 'string') throw new Error('refused: a query');
  const root = await searchRoot(deps, params, known);
  if (!query) return [];
  const answer = (await deps.request('fuzzyFileSearch', {
    query,
    roots: [root],
    cancellationToken: `app-${typeof box === 'string' ? box : 'prompt'}`,
  })) as SearchAnswer;
  return (answer.files ?? []).slice(0, MAX_FILES).map((file) => {
    const p = path.join(root, file.path);
    vouched.add(p);
    const folder = file.match_type === 'directory';
    const image = !folder && IMAGE_EXTENSIONS.has(path.extname(p).toLowerCase());
    return {
      path: p,
      name: file.file_name,
      kind: folder ? 'folder' : image ? 'image' : 'file',
      relative: file.path,
      indices: file.indices ?? [],
    };
  });
}
