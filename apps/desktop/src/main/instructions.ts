// The Instructions window's file, as Claude Code's desktop app edits the
// folder's `CLAUDE.md` and, behind Personal instructions, the user's own:
// the first of the instruction files Koda reads (`koda-memory`) in the
// session's folder, or in Koda's config folder. The page names a session and
// which of the two, never a path.
import { realpath } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { type FilesDeps, inside, type OpenedFile, readText, refuseDangling, saveText } from './files';

export type Scope = 'folder' | 'personal';

/** What Koda reads in a folder and in its config folder: the first there is. */
const NAMES: Record<Scope, readonly string[]> = {
  folder: ['AGENTS.override.md', 'AGENTS.md', 'CLAUDE.md'],
  personal: ['AGENTS.override.md', 'AGENTS.md'],
};
/** The file saved where there is none. */
const NEW_FILE = 'AGENTS.md';

export interface Instructions {
  /** The file's name; with `text` null, the one a save makes. */
  file: string;
  /** What it says; null when there is none yet. */
  text: string | null;
  readOnly: OpenedFile['readOnly'];
}

export interface InstructionsDeps extends FilesDeps {
  /** Koda's config folder; the running user's unless a test gives one. */
  configDir?: string;
}

/** Koda's config folder: `$XDG_CONFIG_HOME/koda`, else `~/.config/koda`. */
function configDir(env: NodeJS.ProcessEnv = process.env): string {
  return path.join(env.XDG_CONFIG_HOME || path.join(env.HOME || os.homedir(), '.config'), 'koda');
}

function scopeOf(sent: unknown): Scope {
  const { scope } = (sent ?? {}) as { scope?: unknown };
  if (scope !== 'folder' && scope !== 'personal') throw new Error('refused: folder or personal');
  return scope;
}

/** Where `name` is, links followed; null when there is no such file. */
async function find(deps: InstructionsDeps, sent: unknown, scope: Scope, name: string): Promise<string | null> {
  let full: string;
  try {
    full =
      scope === 'personal'
        ? await (deps.realpath ?? realpath)(path.join(deps.configDir ?? configDir(), name))
        : (await inside(deps, { ...(sent as object), path: name }, 'path', true)).full;
  } catch (e) {
    if ((e as NodeJS.ErrnoException).code === 'ENOENT') return null;
    throw e;
  }
  const { isFile } = (await deps.request('fs/getMetadata', { path: full })) as { isFile: boolean };
  return isFile ? full : null;
}

/** The instruction file Koda reads there: the first there is, a blank one too, which hides those after it. */
export async function readInstructions(deps: InstructionsDeps, sent: unknown): Promise<Instructions> {
  const scope = scopeOf(sent);
  for (const name of NAMES[scope]) {
    const full = await find(deps, sent, scope, name);
    if (full === null) continue;
    const { text, readOnly } = await readText(deps, full, name);
    // Bytes that aren't UTF-8 read as this, and a save would write that in their place.
    return { file: name, text, readOnly: readOnly ?? (text.includes('\uFFFD') ? 'binary' : null) };
  }
  return { file: NEW_FILE, text: null, readOnly: null };
}

/**
 * Save `text` to `file`, one of the names above, only while it still says
 * `base` (null: isn't there yet). False, and nothing written, when it changed
 * meanwhile, so the window can say so.
 */
export async function writeInstructions(deps: InstructionsDeps, sent: unknown): Promise<boolean> {
  const scope = scopeOf(sent);
  const { file, text, base } = sent as { file?: unknown; text?: unknown; base?: unknown };
  if (typeof file !== 'string' || !NAMES[scope].includes(file)) throw new Error('refused: not an instruction file');
  if (typeof text !== 'string') throw new Error('refused: a file is saved as text');
  if (base !== null && typeof base !== 'string') throw new Error('refused: the text the edits were made against is text');
  const there = await find(deps, sent, scope, file);
  if (there !== null) return saveText(deps, there, text, base);
  if (scope === 'folder') return saveText(deps, (await inside(deps, { ...(sent as object), path: file }, 'path', false)).full, text, base);
  const full = path.join(deps.configDir ?? configDir(), file);
  await refuseDangling(full);
  return saveText(deps, full, text, base);
}
