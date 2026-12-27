// The folders closed to threads: the user's list (`[folder_access]` in Koda's
// config.toml), which Settings shows and changes, and a project's own over it
// (`folderAccess`), on its page. The main process does it: the page can't touch
// Koda's config, and a folder is one that is listed already or that the user
// picks in the system's dialog. The table is written whole, as a path's dots
// would split a key path.
import path from 'node:path';
import type { FolderAccess, Project, ProjectListResponse, ProjectReadResponse } from '../protocol/types.gen';

export interface PrivateFolderDeps {
  request(method: string, params: unknown): Promise<unknown>;
  /** The user's home folder, for a `~/` in a path. */
  home: string;
  /** The folder or file the user picked, or `null` if they cancelled. */
  pick(): Promise<string | null>;
  /** Whether the user confirmed that every thread may read `path`. */
  confirmOpen(path: string): Promise<boolean>;
  /** Whether there is a file at `path`, not a folder. */
  isFile(path: string): boolean;
  /** Whether a repository is checked out in the folder at `path`. */
  inRepository(path: string): boolean;
}

type List = Record<string, FolderAccess>;

/** An entry of the user's list. */
export interface PrivateFolder {
  /** As the list has it. */
  path: string;
  file: boolean;
  access: FolderAccess;
  /** The projects that open it to their threads. */
  openedBy: string[];
}

/** What a project's threads may do with one. */
export interface ProjectFolder {
  path: string;
  file: boolean;
  access: FolderAccess;
  /** What the user's list says of it; `null` when only the project names it. */
  usual: FolderAccess | null;
}

export interface ProjectFolders {
  folders: ProjectFolder[];
  /** The repositories that one of those closed is in: git doesn't work there. */
  repositories: string[];
}

const ACCESS = new Set<unknown>(['open', 'ask', 'deny']);

const listOf = (found: unknown): List =>
  Object.fromEntries(Object.entries((found ?? {}) as Record<string, unknown>).filter(([, access]) => ACCESS.has(access))) as List;

/** The user's list. */
async function read(deps: PrivateFolderDeps): Promise<List> {
  const answer = (await deps.request('config/read', {})) as { config?: { folder_access?: unknown } } | null;
  return listOf(answer?.config?.folder_access);
}

async function projects(deps: PrivateFolderDeps): Promise<Project[]> {
  return ((await deps.request('project/list', {})) as ProjectListResponse).data;
}

/** `named` as a whole path, to compare two that are written differently. */
const whole = (deps: PrivateFolderDeps, named: string) => path.resolve(named === '~' || named.startsWith('~/') ? path.join(deps.home, named.slice(1)) : named);

/** The key of `list` that stands for `named`. */
const keyIn = (deps: PrivateFolderDeps, list: List, named: string) => Object.keys(list).find((key) => whole(deps, key) === whole(deps, named));

const byPath = (a: { path: string }, b: { path: string }) => a.path.localeCompare(b.path);

export async function readPrivateFolders(deps: PrivateFolderDeps): Promise<PrivateFolder[]> {
  const [list, all] = await Promise.all([read(deps), projects(deps)]);
  return Object.entries(list)
    .map(([named, access]) => {
      const opens = (project: Project) => {
        const own = listOf(project.folderAccess);
        return access === 'ask' && own[keyIn(deps, own, named) ?? ''] === 'open';
      };
      return { path: named, file: deps.isFile(whole(deps, named)), access, openedBy: all.filter(opens).map((project) => project.name) };
    })
    .sort(byPath);
}

async function write(deps: PrivateFolderDeps, list: List): Promise<PrivateFolder[]> {
  await deps.request('config/batchWrite', {
    edits: [{ keyPath: 'folder_access', value: Object.keys(list).length ? list : null, mergeStrategy: 'replace' }],
  });
  return readPrivateFolders(deps);
}

/** Close a folder the user picks to every thread. One that is listed stays as it is. */
export async function addPrivateFolder(deps: PrivateFolderDeps): Promise<PrivateFolder[]> {
  const picked = await deps.pick();
  const list = await read(deps);
  if (!picked || keyIn(deps, list, picked)) return readPrivateFolders(deps);
  return write(deps, { ...list, [picked]: 'ask' });
}

/** Change a listed folder; with no `access`, forget it once the user confirms. */
export async function setPrivateFolder(deps: PrivateFolderDeps, sent: unknown): Promise<PrivateFolder[]> {
  const { path: named, access } = (sent ?? {}) as { path?: unknown; access?: unknown };
  if (typeof named !== 'string' || (access !== null && access !== 'ask' && access !== 'deny')) throw new Error('refused: a listed folder, and ask, deny or nothing');
  if (access === null && !(await deps.confirmOpen(named))) return readPrivateFolders(deps);
  const list = await read(deps);
  if (!(named in list)) throw new Error('refused: that folder isn’t listed');
  if (access === null) delete list[named];
  else list[named] = access;
  return write(deps, list);
}

async function projectOf(deps: PrivateFolderDeps, id: unknown): Promise<Project> {
  if (typeof id !== 'string' || !id) throw new Error('refused: a project id');
  return ((await deps.request('project/read', { projectId: id })) as ProjectReadResponse).project;
}

/** What `project`'s threads may do with each folder that it or the user lists. */
function foldersOf(deps: PrivateFolderDeps, list: List, project: Project): ProjectFolders {
  const own = listOf(project.folderAccess);
  const usual = Object.entries(list).map(([named, access]): ProjectFolder => {
    const key = keyIn(deps, own, named);
    // Closed for good, no project opens it.
    return { path: named, file: deps.isFile(whole(deps, named)), usual: access, access: access === 'deny' || !key ? access : own[key] };
  });
  const more = Object.entries(own)
    .filter(([named]) => !keyIn(deps, list, named))
    .map(([named, access]): ProjectFolder => ({ path: named, file: deps.isFile(whole(deps, named)), usual: null, access }));
  const folders = [...usual, ...more].sort(byPath);
  const repositories = new Set<string>();
  for (const folder of folders) {
    if (folder.access === 'open') continue;
    for (let at = whole(deps, folder.path); at !== path.dirname(at); at = path.dirname(at)) {
      if (deps.inRepository(at)) repositories.add(at);
    }
  }
  return { folders, repositories: [...repositories].sort() };
}

export async function readProjectFolders(deps: PrivateFolderDeps, id: unknown): Promise<ProjectFolders> {
  const [list, project] = await Promise.all([read(deps), projectOf(deps, id)]);
  return foldersOf(deps, list, project);
}

/** Set what `project`'s own list says of the folder `named`; what the user's list says already isn't said twice. */
async function change(deps: PrivateFolderDeps, project: Project, named: string, access: FolderAccess): Promise<ProjectFolders> {
  const list = await read(deps);
  const usual = list[keyIn(deps, list, named) ?? ''] ?? 'open';
  if (usual === 'deny') throw new Error('refused: closed for good in Settings');
  const own = listOf(project.folderAccess);
  const key = keyIn(deps, own, named);
  if (key) delete own[key];
  if (access !== usual) own[key ?? named] = access;
  const answer = (await deps.request('project/update', { projectId: project.id, folderAccess: own })) as ProjectReadResponse;
  return foldersOf(deps, list, answer.project);
}

/** Close a folder the user picks to the threads of project `id`. */
export async function addProjectFolder(deps: PrivateFolderDeps, id: unknown): Promise<ProjectFolders> {
  const picked = await deps.pick();
  const shown = await readProjectFolders(deps, id);
  if (!picked || shown.folders.some((folder) => whole(deps, folder.path) === whole(deps, picked))) return shown;
  return change(deps, await projectOf(deps, id), picked, 'ask');
}

/** Change what a listed folder is to the threads of a project. */
export async function setProjectFolder(deps: PrivateFolderDeps, sent: unknown): Promise<ProjectFolders> {
  const { projectId, path: named, access } = (sent ?? {}) as { projectId?: unknown; path?: unknown; access?: unknown };
  if (typeof named !== 'string' || !ACCESS.has(access)) throw new Error('refused: a listed folder, and open, ask or deny');
  const { folders } = await readProjectFolders(deps, projectId);
  if (!folders.some((folder) => folder.path === named)) throw new Error('refused: that folder isn’t listed');
  return change(deps, await projectOf(deps, projectId), named, access as FolderAccess);
}
