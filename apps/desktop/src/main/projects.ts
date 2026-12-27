// What the page asks of the projects that the main process carries out, as it
// does for threads (`threads.ts`): a project's threads work in its folder, so
// that is one the user picked or one that has a thread, and removing a project
// asks first.
import type { Project, ProjectCreateResponse, ProjectReadResponse, ProjectUpdateResponse } from '../protocol/types.gen';
import { allowedFolder, type PickedFolders, type ThreadActionDeps } from './threads';

export interface ProjectActionDeps extends Pick<ThreadActionDeps, 'request'> {
  /** Whether the user confirmed removing the project called `name`. */
  confirmDeleteProject(name: string): Promise<boolean>;
}

const TEXTS = ['id', 'name', 'instructions', 'folder', 'icon', 'color'];
const FIELDS = [...TEXTS, 'openToOthers'];

/** Make a project from the form, or change what is sent of project `id`. */
export async function saveProject(deps: ProjectActionDeps, picked: PickedFolders, sent: unknown): Promise<Project> {
  const o = (sent ?? {}) as Record<string, unknown>;
  const extra = Object.keys(o).filter((key) => !FIELDS.includes(key));
  if (extra.length) throw new Error(`refused: a project takes ${FIELDS.join(', ')}, not ${extra.join(', ')}`);
  if (TEXTS.some((key) => o[key] !== undefined && typeof o[key] !== 'string')) throw new Error('refused: a project’s fields are text');
  const { openToOthers } = o;
  if (openToOthers !== undefined && typeof openToOthers !== 'boolean') throw new Error('refused: a project is open to others or not');
  const { id, name, instructions, folder, icon, color } = o as Partial<Record<string, string>>;
  const before = id === undefined ? undefined : ((await deps.request('project/read', { projectId: id })) as ProjectReadResponse).project;
  if (!before && (name === undefined || folder === undefined)) throw new Error('refused: a new project has a name and a folder');
  // The other folders a project may have stay.
  const others = before?.roots.slice(1).filter((root) => root.path !== folder) ?? [];
  const roots = folder === undefined ? undefined : [{ path: await allowedFolder(deps, picked, folder) }, ...others];
  const looks = { ...(icon === undefined ? {} : { icon }), ...(color === undefined ? {} : { color }) };
  const metadata = Object.keys(looks).length ? { ...before?.metadata, ...looks } : undefined;
  const params = {
    ...(name === undefined ? {} : { name }),
    ...(instructions === undefined ? {} : { instructions }),
    ...(roots ? { roots } : {}),
    ...(metadata ? { metadata } : {}),
    ...(openToOthers === undefined ? {} : { openToOthers }),
  };
  const answer = before
    ? await deps.request('project/update', { projectId: before.id, ...params })
    : await deps.request('project/create', params);
  return (answer as ProjectCreateResponse | ProjectUpdateResponse).project;
}

/** Remove project `id`, once the user confirmed it; whether it was. */
export async function deleteProject(deps: ProjectActionDeps, id: unknown): Promise<boolean> {
  if (typeof id !== 'string' || !id) throw new Error('refused: a project id');
  const { project } = (await deps.request('project/read', { projectId: id })) as ProjectReadResponse;
  if (!(await deps.confirmDeleteProject(project.name))) return false;
  await deps.request('project/delete', { projectId: id });
  return true;
}
