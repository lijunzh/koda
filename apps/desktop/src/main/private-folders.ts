// The folders closed to threads: the user's list (`[folder_access]` in Koda's
// config.toml), which Settings shows and changes, and a project's own over it
// (`folderAccess`), on its page. The main process does it: the page can't touch
// Koda's config, and a folder is one that is listed already or that the user
// picks in the system's dialog. The list is written whole, as a path's dots
// would split a key path, so changes go one after the other.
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
  /** What the list says of it, or `deny` in a folder that is closed for good. */
  access: FolderAccess;
  /** Whether a folder above it is closed for good, so that this entry changes nothing. */
  within: boolean;
  /** The projects that open it to their threads. */
  openedBy: string[];
}

/** What a project's threads may do with one. */
export interface ProjectFolder {
  path: string;
  file: boolean;
  access: FolderAccess;
  /** What it would be without the project's own entry for it. */
  usual: FolderAccess;
  /** Whether the user's list closes it for good. */
  forGood: boolean;
}

export interface ProjectFolders {
  folders: ProjectFolder[];
  /** The repositories that one of those closed is in: git doesn't work there. */
  repositories: string[];
}

const ACCESS = new Set<unknown>(['open', 'ask', 'deny']);

const listOf = (found: unknown): List =>
  Object.fromEntries(Object.entries((found ?? {}) as Record<string, unknown>).filter(([, access]) => ACCESS.has(access))) as List;

interface Read {
  list: List;
  /** The config file's version then: it is written only if it is still that. */
  version: string | undefined;
}

async function read(deps: PrivateFolderDeps): Promise<Read> {
  const answer = (await deps.request('config/read', { includeLayers: true })) as {
    config?: { folder_access?: unknown };
    layers?: Array<{ name?: { type?: string }; version?: string }>;
  } | null;
  return { list: listOf(answer?.config?.folder_access), version: answer?.layers?.find((layer) => layer.name?.type === 'user')?.version };
}

async function projects(deps: PrivateFolderDeps): Promise<Project[]> {
  return ((await deps.request('project/list', {})) as ProjectListResponse).data;
}

/** `named` as a whole path, to compare two that are written differently. */
const whole = (deps: PrivateFolderDeps, named: string) => path.resolve(named === '~' || named.startsWith('~/') ? path.join(deps.home, named.slice(1)) : named);

/** The key of `list` that stands for `named`. */
const keyIn = (deps: PrivateFolderDeps, list: List, named: string) => Object.keys(list).find((key) => whole(deps, key) === whole(deps, named));

/** What `lists` make of `named`, a later one over an earlier: the nearest entry above it or on it, but below one that says `deny` that. */
function accessIn(deps: PrivateFolderDeps, lists: List[], named: string): FolderAccess {
  const rules = new Map<string, FolderAccess>();
  for (const list of lists) {
    for (const [key, access] of Object.entries(list)) {
      if (rules.get(whole(deps, key)) !== 'deny') rules.set(whole(deps, key), access);
    }
  }
  let nearest: FolderAccess | undefined;
  for (let at = whole(deps, named); ; at = path.dirname(at)) {
    const access = rules.get(at);
    if (access === 'deny') return 'deny';
    nearest ??= access;
    if (at === path.dirname(at)) return nearest ?? 'open';
  }
}

const without = (list: List, key: string | undefined): List => Object.fromEntries(Object.entries(list).filter(([other]) => other !== key));

const byPath = (a: { path: string }, b: { path: string }) => a.path.localeCompare(b.path);

/** The change under way, which the next one waits for. */
let changing: Promise<unknown> = Promise.resolve();

function next<T>(change: () => Promise<T>): Promise<T> {
  const done = changing.then(change);
  changing = done.catch(() => {});
  return done;
}

export async function readPrivateFolders(deps: PrivateFolderDeps): Promise<PrivateFolder[]> {
  const [{ list }, all] = await Promise.all([read(deps), projects(deps)]);
  return Object.entries(list)
    .map(([named, own]) => {
      const access = accessIn(deps, [list], named);
      const opens = (project: Project) => access === 'ask' && accessIn(deps, [list, listOf(project.folderAccess)], named) === 'open';
      const openedBy = all.filter(opens).map((project) => project.name);
      return { path: named, file: deps.isFile(whole(deps, named)), access, within: access !== own, openedBy };
    })
    .sort(byPath);
}

async function write(deps: PrivateFolderDeps, list: List, version: string | undefined): Promise<PrivateFolder[]> {
  await deps.request('config/batchWrite', {
    edits: [{ keyPath: 'folder_access', value: Object.keys(list).length ? list : null, mergeStrategy: 'replace' }],
    ...(version === undefined ? {} : { expectedVersion: version }),
  });
  return readPrivateFolders(deps);
}

/** Close a folder the user picks to every thread. One that is closed stays as it is. */
export async function addPrivateFolder(deps: PrivateFolderDeps): Promise<PrivateFolder[]> {
  const picked = await deps.pick();
  return next(async () => {
    const { list, version } = await read(deps);
    const key = picked ? keyIn(deps, list, picked) : undefined;
    if (!picked || (key && list[key] !== 'open')) return readPrivateFolders(deps);
    return write(deps, { ...list, [key ?? picked]: 'ask' }, version);
  });
}

/** Change a listed folder; with no `access`, forget it, once the user confirms if every thread can then read it. */
export async function setPrivateFolder(deps: PrivateFolderDeps, sent: unknown): Promise<PrivateFolder[]> {
  const { path: named, access } = (sent ?? {}) as { path?: unknown; access?: unknown };
  if (typeof named !== 'string' || (access !== null && access !== 'ask' && access !== 'deny')) throw new Error('refused: a listed folder, and ask, deny or nothing');
  if (access === null) {
    const { list } = await read(deps);
    const opens = accessIn(deps, [without(list, named)], named) === 'open' && list[named] !== 'open';
    if (opens && !(await deps.confirmOpen(named))) return readPrivateFolders(deps);
  }
  return next(async () => {
    const { list, version } = await read(deps);
    if (!Object.hasOwn(list, named)) throw new Error('refused: that folder isn’t listed');
    return write(deps, access === null ? without(list, named) : { ...list, [named]: access }, version);
  });
}

async function projectOf(deps: PrivateFolderDeps, id: unknown): Promise<Project> {
  if (typeof id !== 'string' || !id) throw new Error('refused: a project id');
  return ((await deps.request('project/read', { projectId: id })) as ProjectReadResponse).project;
}

/** What `project`'s threads may do with each folder that it or the user lists. */
function foldersOf(deps: PrivateFolderDeps, list: List, project: Project): ProjectFolders {
  const own = listOf(project.folderAccess);
  const listed = [...Object.keys(list), ...Object.keys(own).filter((named) => !keyIn(deps, list, named))];
  const folders = listed
    .map((named): ProjectFolder => ({
      path: named,
      file: deps.isFile(whole(deps, named)),
      access: accessIn(deps, [list, own], named),
      usual: accessIn(deps, [list, without(own, keyIn(deps, own, named))], named),
      forGood: accessIn(deps, [list], named) === 'deny',
    }))
    .sort(byPath);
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
  const [{ list }, project] = await Promise.all([read(deps), projectOf(deps, id)]);
  return foldersOf(deps, list, project);
}

/** Set what the project's own list says of the folder `named`. Where it is so without, and still shown or open anyway, nothing is kept. */
async function change(deps: PrivateFolderDeps, project: Project, named: string, access: FolderAccess): Promise<ProjectFolders> {
  const { list } = await read(deps);
  if (accessIn(deps, [list], named) === 'deny') throw new Error('refused: closed for good in Settings');
  const before = listOf(project.folderAccess);
  const key = keyIn(deps, before, named);
  const own = without(before, key);
  const same = accessIn(deps, [list, own], named) === access;
  if (!same || (access !== 'open' && !keyIn(deps, list, named))) own[key ?? named] = access;
  const answer = (await deps.request('project/update', { projectId: project.id, folderAccess: own })) as ProjectReadResponse;
  return foldersOf(deps, list, answer.project);
}

/** Add a folder the user picks to those of project `id`: closed to its threads until the user opens it. */
export async function addProjectFolder(deps: PrivateFolderDeps, id: unknown): Promise<ProjectFolders> {
  const picked = await deps.pick();
  return next(async () => {
    const shown = await readProjectFolders(deps, id);
    if (!picked || shown.folders.some((folder) => whole(deps, folder.path) === whole(deps, picked))) return shown;
    return change(deps, await projectOf(deps, id), picked, 'ask');
  });
}

/** Change what a listed folder is to the threads of a project. */
export function setProjectFolder(deps: PrivateFolderDeps, sent: unknown): Promise<ProjectFolders> {
  const { projectId, path: named, access } = (sent ?? {}) as { projectId?: unknown; path?: unknown; access?: unknown };
  return next(async () => {
    if (typeof named !== 'string' || !ACCESS.has(access)) throw new Error('refused: a listed folder, and open, ask or deny');
    const { folders } = await readProjectFolders(deps, projectId);
    if (!folders.some((folder) => folder.path === named)) throw new Error('refused: that folder isn’t listed');
    return change(deps, await projectOf(deps, projectId), named, access as FolderAccess);
  });
}
