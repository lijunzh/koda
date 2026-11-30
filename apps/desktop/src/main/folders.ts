// The Environment card's folder actions, as Claude Code's desktop app has
// them: show a folder in Finder, or open a terminal there. The page names a
// session and which of its folders, never a path: the main process looks the
// folder up (the session's `cwd` from the server, the notes vault from
// config.toml), so a page can't have Finder or Terminal open anything else.
import { homedir } from 'node:os';
import path from 'node:path';
import { readNotesVault } from './notes-vault';

/** Which of a session's folders: where it works, or the notes vault. */
export type FolderKind = 'project' | 'vault';

export interface FolderDeps {
  request(method: string, params: unknown): Promise<unknown>;
  /** Whether `folder` is a folder on this computer. */
  isFolder(folder: string): Promise<boolean>;
  /** Show it in Finder. */
  reveal(folder: string): void;
  /** Open a terminal window there. */
  openTerminal(folder: string): Promise<void>;
}

interface Target {
  sessionId: string;
  folder: FolderKind;
}

function target(sent: unknown): Target {
  const { sessionId, folder } = (sent ?? {}) as Record<string, unknown>;
  if (typeof sessionId !== 'string' || !sessionId) throw new Error('refused: no session');
  if (folder !== 'project' && folder !== 'vault') throw new Error('refused: project or vault');
  return { sessionId, folder };
}

/** `~` and `~/…` as the home folder, as Koda reads `notes_vault`. */
export function expandHome(folder: string, home = homedir()): string {
  if (folder === '~') return home;
  if (folder.startsWith('~/')) return path.join(home, folder.slice(2));
  return folder;
}

/** The folder `sent` names, checked to be one on this computer. */
export async function folderFor(deps: FolderDeps, sent: unknown): Promise<string> {
  const { sessionId, folder } = target(sent);
  let found: string | null;
  if (folder === 'vault') {
    const vault = await readNotesVault(deps);
    found = vault === null ? null : expandHome(vault);
  } else {
    const answer = (await deps.request('session/read', { sessionId })) as { session?: { cwd?: unknown } } | null;
    const cwd = answer?.session?.cwd;
    found = typeof cwd === 'string' ? cwd : null;
  }
  if (!found || !path.isAbsolute(found)) throw new Error(`refused: the session has no ${folder} folder`);
  if (!(await deps.isFolder(found))) throw new Error(`refused: ${found} isn't a folder here`);
  return found;
}

/** Show the folder `sent` names in Finder. */
export async function revealFolder(deps: FolderDeps, sent: unknown): Promise<void> {
  deps.reveal(await folderFor(deps, sent));
}

/** Open a terminal in the folder `sent` names. */
export async function openTerminalIn(deps: FolderDeps, sent: unknown): Promise<void> {
  await deps.openTerminal(await folderFor(deps, sent));
}

/**
 * What the session's working tree changes against the closest commit a
 * remote has (`gitDiffToRemote`), for the Changes pane: its commands' and
 * sub-agents' edits included. The folder is the session's, looked up here.
 */
export async function workingTreeDiff(deps: FolderDeps, sent: unknown): Promise<unknown> {
  const { sessionId } = (sent ?? {}) as Record<string, unknown>;
  const cwd = await folderFor(deps, { sessionId, folder: 'project' });
  return deps.request('gitDiffToRemote', { cwd });
}
