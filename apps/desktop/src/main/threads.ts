// Starting and deleting threads, which the page asks for but the main
// process carries out: a new thread's folder decides where its commands may
// write, so it is one the user picked in the system's folder picker, or one
// that already has a thread, never a path the page made up; its provider is
// one the server lists, and never comes with an endpoint; and deleting one is
// for good, so the user confirms it in a system dialog that names the thread
// as the server stores it.

/** What these actions need: the server, and the system dialogs. */
export interface ThreadActionDeps {
  request(method: string, params: unknown): Promise<unknown>;
  /** The folder the user picked, or `null` if they cancelled. */
  pickFolder(): Promise<string | null>;
  /** Whether the user confirmed deleting the thread called `label`. */
  confirmDelete(label: string): Promise<boolean>;
  /** Whether the user confirmed letting thread `label` work in Auto. */
  confirmAuto(label: string): Promise<boolean>;
  /** Whether `folder` is in a git repository, for the Worktree toggle. */
  isRepository(folder: string): Promise<boolean>;
  /**
   * Whether the user confirmed archiving thread `label` though its
   * worktree, at `worktree`, holds work that goes with it: `lost` says what,
   * "uncommitted changes" or "a commit on no branch", say.
   */
  confirmArchiveAnyway(label: string, worktree: string, lost: string): Promise<boolean>;
}

interface ThreadShape {
  id: string;
  name?: string | null;
  preview?: string;
}

/** The folders the user picked in the system's dialog since the app started. */
export type PickedFolders = Set<string>;

/** Ask the user for a folder, and remember it as one a thread may start in. */
export async function pickFolder(deps: ThreadActionDeps, picked: PickedFolders): Promise<string | null> {
  const folder = await deps.pickFolder();
  if (folder) picked.add(folder);
  return folder;
}

/**
 * A new thread in `folder`, on `provider` and `model` when the page names
 * them. Refused unless the user picked the folder in the system's dialog or a
 * thread already works in it, and unless the provider is one the server
 * lists: the page chooses among what the user and the server already allow.
 */
export async function startThread(deps: ThreadActionDeps, picked: PickedFolders, options: unknown): Promise<unknown> {
  const o = (options ?? {}) as Record<string, unknown>;
  const extra = Object.keys(o).filter((key) => !['folder', 'provider', 'model', 'worktree', 'project'].includes(key));
  if (extra.length) throw new Error(`refused: a new thread takes folder, provider, model, worktree and project, not ${extra.join(', ')}`);
  const { provider, model, worktree } = o;
  const folder = await allowedFolder(deps, picked, o.folder);
  const params: Record<string, unknown> = { cwd: folder };
  // In a worktree of its own, as Claude Code's Worktree toggle starts one:
  // the server makes it, in Koda's worktrees folder.
  if (worktree !== undefined && worktree !== false) {
    if (worktree !== true) throw new Error('refused: worktree is true or false');
    params.worktree = true;
  }
  if (o.project !== undefined) {
    if (typeof o.project !== 'string') throw new Error('refused: a project id');
    params.projectId = o.project;
  }
  if (provider !== undefined) {
    if (typeof provider !== 'string') throw new Error('refused: a provider id');
    const listed = (await deps.request('modelProvider/list', {})) as { data?: Array<{ id: string }> };
    if (!listed.data?.some((p) => p.id === provider)) throw new Error('refused: a provider the server lists');
    params.modelProvider = provider;
  }
  if (model !== undefined) {
    if (typeof model !== 'string' || !model || model.length > 200) throw new Error('refused: a model id');
    params.model = model;
  }
  const started = (await deps.request('thread/start', params)) as { thread: ThreadShape };
  return started.thread;
}

/** `folder`, refused unless the user picked it in the system's dialog, a thread already works in it, or it is a project's. */
export async function allowedFolder(deps: Pick<ThreadActionDeps, 'request'>, picked: PickedFolders, folder: unknown): Promise<string> {
  if (typeof folder !== 'string' || !folder) throw new Error('refused: a folder');
  if (!picked.has(folder)) {
    const known = (await deps.request('thread/list', { cwd: folder, limit: 1 })) as { data?: unknown[] };
    if (!known.data?.length && !(await isAProjects(deps, folder))) {
      throw new Error('refused: a folder the user picked, or one that has a thread');
    }
  }
  return folder;
}

/** Whether `folder` is one of a project's: the user picked it here, or gave it to the project in another client. */
async function isAProjects(deps: Pick<ThreadActionDeps, 'request'>, folder: string): Promise<boolean> {
  const { data } = (await deps.request('project/list', {})) as { data?: Array<{ roots: Array<{ path: string }> }> };
  return Boolean(data?.some((project) => project.roots.some((root) => root.path === folder)));
}

/** Whether a new thread in `folder` may have a worktree: the folder is in a git repository. */
export async function folderIsRepository(deps: ThreadActionDeps, picked: PickedFolders, folder: unknown): Promise<boolean> {
  return deps.isRepository(await allowedFolder(deps, picked, folder));
}

/** What the server's refusal says a worktree would lose: its changes, its commits on no branch, or both. */
interface WorktreeRefusal {
  worktreeChanges?: boolean;
  worktree?: string;
  uncommittedChanges?: boolean;
  commitsOnNoBranch?: number | null;
}

/** The work a refused archive would lose, in words for the dialog. */
function lostWork(data: WorktreeRefusal): string {
  const n = data.commitsOnNoBranch ?? 0;
  const commits = n === 1 ? 'a commit on no branch' : n > 1 ? `${n} commits on no branch` : '';
  if (!commits) return 'uncommitted changes';
  return data.uncommittedChanges ? `uncommitted changes and ${commits}` : commits;
}

/**
 * Archive thread `id`. A worktree of its own goes with it, as Claude Code's
 * desktop app deletes an archived thread's: the server removes one with
 * nothing to lose, and refuses one with uncommitted changes or commits on no
 * branch (the worktree is detached, so nothing else keeps them), which then
 * go only once the user confirms in a system dialog ("Archive anyway").
 * Whether it was archived.
 */
export async function archiveThread(deps: ThreadActionDeps, id: unknown): Promise<boolean> {
  if (typeof id !== 'string' || !id) throw new Error('refused: a thread id');
  try {
    await deps.request('thread/archive', { threadId: id });
    return true;
  } catch (e) {
    const data = (e as { data?: WorktreeRefusal }).data;
    if (!data?.worktreeChanges) throw e;
    const read = (await deps.request('thread/read', { threadId: id })) as { thread: ThreadShape };
    const label = read.thread.name || read.thread.preview || 'this thread';
    if (!(await deps.confirmArchiveAnyway(label, data.worktree ?? 'its worktree', lostWork(data)))) return false;
    await deps.request('thread/archive', { threadId: id, discardWorktreeChanges: true });
    return true;
  }
}

/** Delete thread `id` once the user confirms it. Whether it was deleted. */
export async function deleteThread(deps: ThreadActionDeps, id: unknown): Promise<boolean> {
  if (typeof id !== 'string' || !id) throw new Error('refused: a thread id');
  const read = (await deps.request('thread/read', { threadId: id })) as { thread: ThreadShape };
  const label = read.thread.name || read.thread.preview || 'this thread';
  if (!(await deps.confirmDelete(label))) return false;
  await deps.request('thread/delete', { threadId: id });
  return true;
}

/**
 * Put thread `id` in `mode`. Plan only lowers what Koda may do; Auto lets it
 * edit and run commands without asking (inside the sandbox), so the user
 * confirms it first in a system dialog. Whether the mode changed.
 */
export async function setMode(deps: ThreadActionDeps, id: unknown, mode: unknown): Promise<boolean> {
  if (typeof id !== 'string' || !id) throw new Error('refused: a thread id');
  if (mode !== 'auto' && mode !== 'plan') throw new Error('refused: auto or plan');
  if (mode === 'auto') {
    const read = (await deps.request('thread/read', { threadId: id })) as { thread: ThreadShape };
    const label = read.thread.name || read.thread.preview || 'this thread';
    if (!(await deps.confirmAuto(label))) return false;
  }
  await deps.request('thread/settings/update', { threadId: id, mode });
  return true;
}
