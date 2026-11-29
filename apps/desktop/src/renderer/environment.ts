// The rows of the Environment card, as Claude Code's desktop app lists them:
// the folder the session works in, its branch, and the notes vault. Each
// says what its menu offers; the card draws them.
import type { GitInfo } from '../protocol/types.gen';
import { folderName } from './sessions';

export type EnvironmentAction = 'reveal' | 'copy' | 'terminal';

export interface EnvironmentRow {
  key: 'project' | 'branch' | 'vault';
  /** What the row shows. */
  name: string;
  /** Shown after it, quieter: a folder's parent. */
  detail?: string;
  /** The tooltip: the whole path, or the remote. */
  title: string;
  /** The menu's name, for assistive tech and tests. */
  menuLabel: string;
  /** What Copy puts on the clipboard. */
  copy: string;
  /** The folder Show in Finder and Open in terminal act on. */
  folder: 'project' | 'vault';
  actions: EnvironmentAction[];
}

interface Inputs {
  folder: string | null;
  gitInfo: GitInfo | null;
  /** The notes vault as config.toml names it (`~/notes`), or null. */
  vault: string | null;
  /** Open in terminal is there on a Mac only. */
  mac: boolean;
}

const parent = (folder: string) => {
  const cut = folder.replace(/\/+$/, '').lastIndexOf('/');
  return cut <= 0 ? folder.slice(0, 1) : folder.slice(0, cut);
};

/**
 * Whether the vault, as written (`~/notes`), is the session's folder. The
 * page doesn't know the home folder, so `~/notes` matches a folder that ends
 * in `/notes` two or more levels down (`/Users/me/notes`).
 */
export function isVault(folder: string, vault: string): boolean {
  const trimmed = (path: string) => path.replace(/\/+$/, '');
  if (!vault.startsWith('~')) return trimmed(folder) === trimmed(vault);
  const rest = trimmed(vault.slice(1));
  const home = rest ? trimmed(folder).slice(0, -rest.length) : trimmed(folder);
  return (rest === '' || trimmed(folder).endsWith(rest)) && home.split('/').filter(Boolean).length >= 2;
}

export function environmentRows({ folder, gitInfo, vault, mac }: Inputs): EnvironmentRow[] {
  const folderActions: EnvironmentAction[] = mac ? ['reveal', 'copy', 'terminal'] : ['reveal', 'copy'];
  const rows: EnvironmentRow[] = [];
  if (folder) {
    rows.push({
      key: 'project',
      name: folderName(folder),
      detail: parent(folder),
      title: folder,
      menuLabel: `Folder ${folderName(folder)}`,
      copy: folder,
      folder: 'project',
      actions: folderActions,
    });
  }
  const branch = gitInfo?.branch;
  const sha = gitInfo?.sha;
  if (folder && (branch || sha)) {
    // Detached, as in a worktree Koda made: the commit instead.
    const name = branch ?? `detached at ${sha!.slice(0, 7)}`;
    rows.push({
      key: 'branch',
      name,
      title: gitInfo?.originUrl ? `${name} · ${gitInfo.originUrl}` : name,
      menuLabel: `Branch ${name}`,
      copy: branch ?? sha!,
      folder: 'project',
      actions: mac ? ['copy', 'terminal'] : ['copy'],
    });
  }
  if (vault && !(folder && isVault(folder, vault))) {
    rows.push({
      key: 'vault',
      name: folderName(vault),
      detail: parent(vault),
      title: `Notes vault: ${vault}`,
      menuLabel: `Notes vault ${folderName(vault)}`,
      copy: vault,
      folder: 'vault',
      actions: folderActions,
    });
  }
  return rows;
}
