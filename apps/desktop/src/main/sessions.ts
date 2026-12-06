// Starting and deleting sessions, which the page asks for but the main
// process carries out: a new session's folder decides where its commands may
// write, so it is one the user picked in the system's folder picker, or one
// that already has a session, never a path the page made up; its provider is
// one the server lists, and never comes with an endpoint; and deleting one is
// for good, so the user confirms it in a system dialog that names the session
// as the server stores it.

/** What these actions need: the server, and the system dialogs. */
export interface SessionActionDeps {
  request(method: string, params: unknown): Promise<unknown>;
  /** The folder the user picked, or `null` if they cancelled. */
  pickFolder(): Promise<string | null>;
  /** Whether the user confirmed deleting the session called `label`. */
  confirmDelete(label: string): Promise<boolean>;
  /** Whether the user confirmed letting session `label` work in Auto. */
  confirmAuto(label: string): Promise<boolean>;
  /** Whether `folder` is in a git repository, for the Worktree toggle. */
  isRepository(folder: string): Promise<boolean>;
  /**
   * Whether the user confirmed archiving session `label` though its
   * worktree, at `worktree`, holds work that goes with it: `lost` says what,
   * "uncommitted changes" or "a commit on no branch", say.
   */
  confirmArchiveAnyway(label: string, worktree: string, lost: string): Promise<boolean>;
}

interface SessionShape {
  id: string;
  name?: string | null;
  preview?: string;
}

/** The folders the user picked in the system's dialog since the app started. */
export type PickedFolders = Set<string>;

/** Ask the user for a folder, and remember it as one a session may start in. */
export async function pickFolder(deps: SessionActionDeps, picked: PickedFolders): Promise<string | null> {
  const folder = await deps.pickFolder();
  if (folder) picked.add(folder);
  return folder;
}

/**
 * A new session in `folder`, on `provider` and `model` when the page names
 * them. Refused unless the user picked the folder in the system's dialog or a
 * session already works in it, and unless the provider is one the server
 * lists: the page chooses among what the user and the server already allow.
 */
export async function startSession(deps: SessionActionDeps, picked: PickedFolders, options: unknown): Promise<unknown> {
  const o = (options ?? {}) as Record<string, unknown>;
  const extra = Object.keys(o).filter((key) => !['folder', 'provider', 'model', 'worktree'].includes(key));
  if (extra.length) throw new Error(`refused: a new session takes folder, provider, model and worktree, not ${extra.join(', ')}`);
  const { provider, model, worktree } = o;
  const folder = await allowedFolder(deps, picked, o.folder);
  const params: Record<string, unknown> = { cwd: folder };
  // In a worktree of its own, as Claude Code's Worktree toggle starts one:
  // the server makes it, in Koda's worktrees folder.
  if (worktree !== undefined && worktree !== false) {
    if (worktree !== true) throw new Error('refused: worktree is true or false');
    params.worktree = true;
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
  const started = (await deps.request('session/start', params)) as { session: SessionShape };
  return started.session;
}

/** `folder`, refused unless the user picked it in the system's dialog, or a session already works in it. */
async function allowedFolder(deps: SessionActionDeps, picked: PickedFolders, folder: unknown): Promise<string> {
  if (typeof folder !== 'string' || !folder) throw new Error('refused: a folder');
  if (!picked.has(folder)) {
    const known = (await deps.request('session/list', { cwd: folder, limit: 1 })) as { data?: unknown[] };
    if (!known.data?.length) throw new Error('refused: a folder the user picked, or one that has a session');
  }
  return folder;
}

/** Whether a new session in `folder` may have a worktree: the folder is in a git repository. */
export async function folderIsRepository(deps: SessionActionDeps, picked: PickedFolders, folder: unknown): Promise<boolean> {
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
 * Archive session `id`. A worktree of its own goes with it, as Claude Code's
 * desktop app deletes an archived session's: the server removes one with
 * nothing to lose, and refuses one with uncommitted changes or commits on no
 * branch (the worktree is detached, so nothing else keeps them), which then
 * go only once the user confirms in a system dialog ("Archive anyway").
 * Whether it was archived.
 */
export async function archiveSession(deps: SessionActionDeps, id: unknown): Promise<boolean> {
  if (typeof id !== 'string' || !id) throw new Error('refused: a session id');
  try {
    await deps.request('session/archive', { sessionId: id });
    return true;
  } catch (e) {
    const data = (e as { data?: WorktreeRefusal }).data;
    if (!data?.worktreeChanges) throw e;
    const read = (await deps.request('session/read', { sessionId: id })) as { session: SessionShape };
    const label = read.session.name || read.session.preview || 'this session';
    if (!(await deps.confirmArchiveAnyway(label, data.worktree ?? 'its worktree', lostWork(data)))) return false;
    await deps.request('session/archive', { sessionId: id, discardWorktreeChanges: true });
    return true;
  }
}

/** Delete session `id` once the user confirms it. Whether it was deleted. */
export async function deleteSession(deps: SessionActionDeps, id: unknown): Promise<boolean> {
  if (typeof id !== 'string' || !id) throw new Error('refused: a session id');
  const read = (await deps.request('session/read', { sessionId: id })) as { session: SessionShape };
  const label = read.session.name || read.session.preview || 'this session';
  if (!(await deps.confirmDelete(label))) return false;
  await deps.request('session/delete', { sessionId: id });
  return true;
}

/**
 * Put session `id` in `mode`. Plan only lowers what Koda may do; Auto lets it
 * edit and run commands without asking (inside the sandbox), so the user
 * confirms it first in a system dialog. Whether the mode changed.
 */
export async function setMode(deps: SessionActionDeps, id: unknown, mode: unknown): Promise<boolean> {
  if (typeof id !== 'string' || !id) throw new Error('refused: a session id');
  if (mode !== 'auto' && mode !== 'plan') throw new Error('refused: auto or plan');
  if (mode === 'auto') {
    const read = (await deps.request('session/read', { sessionId: id })) as { session: SessionShape };
    const label = read.session.name || read.session.preview || 'this session';
    if (!(await deps.confirmAuto(label))) return false;
  }
  await deps.request('session/settings/update', { sessionId: id, mode });
  return true;
}
