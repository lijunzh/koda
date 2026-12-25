// The Instructions window's file, as Claude Code's desktop app edits the
// folder's `CLAUDE.md` and, behind Personal instructions, the user's own:
// the first of the instruction files Koda reads (`koda-memory`) in the
// session's folder, or in Koda's config folder. The page names a session and
// which of the two, never a path.
import { realpath } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { type FilesDeps, inside, type OpenedFile, readText, saveText } from './files';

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

/** Where `name` is, links followed; null when it isn't there. */
async function find(deps: InstructionsDeps, sent: unknown, scope: Scope, name: string): Promise<string | null> {
  try {
    if (scope === 'personal') return await (deps.realpath ?? realpath)(path.join(deps.configDir ?? configDir(), name));
    return (await inside(deps, { ...(sent as object), path: name }, 'path', true)).full;
  } catch (e) {
    if ((e as NodeJS.ErrnoException).code === 'ENOENT') return null;
    throw e;
  }
}

/** The instruction file Koda reads there; a blank one, which Koda passes over, only when it is all there is. */
export async function readInstructions(deps: InstructionsDeps, sent: unknown): Promise<Instructions> {
  const scope = scopeOf(sent);
  let blank: Instructions | null = null;
  for (const name of NAMES[scope]) {
    const full = await find(deps, sent, scope, name);
    if (full === null) continue;
    const { text, readOnly } = await readText(deps, full, name);
    if (text.trim() || readOnly) return { file: name, text, readOnly };
    blank ??= { file: name, text, readOnly };
  }
  return blank ?? { file: NEW_FILE, text: null, readOnly: null };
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
  const full =
    there ??
    (scope === 'personal'
      ? path.join(deps.configDir ?? configDir(), file)
      : (await inside(deps, { ...(sent as object), path: file }, 'path', false)).full);
  return saveText(deps, full, text, base);
}
