// Projects in the main process: what the page may send, and what is asked first.
import { expect, it } from 'vitest';
import { deleteProject, type ProjectActionDeps, saveProject } from '../src/main/projects';
import { startThread, type ThreadActionDeps } from '../src/main/threads';

const STORED = { id: 'p', name: 'Weather', roots: [{ path: '/work/app' }, { path: '/work/docs' }], metadata: { icon: 'cloud', color: 'blue', other: 'x' } };

function deps(yes = true) {
  const sent: Array<[string, unknown]> = [];
  const asked: string[] = [];
  const d: ProjectActionDeps = {
    request: async (method, params) => {
      sent.push([method, params]);
      if (method === 'thread/list') return { data: (params as { cwd: string }).cwd === '/work/known' ? [{}] : [] };
      if (method === 'project/list') return { data: [STORED] };
      if (method === 'thread/start') return { thread: { id: 't' } };
      return { project: STORED };
    },
    confirmDeleteProject: async (name) => (asked.push(name), yes),
  };
  return { d, asked, last: (method: string) => sent.findLast(([m]) => m === method)?.[1] };
}

it('makes a project in a folder the user picked or worked in', async () => {
  const { d, last } = deps();
  await saveProject(d, new Set(['/picked']), { name: 'Weather', instructions: 'Metric.', folder: '/picked', icon: 'leaf', color: 'green' });
  expect(last('project/create')).toEqual({
    name: 'Weather',
    instructions: 'Metric.',
    roots: [{ path: '/picked' }],
    metadata: { icon: 'leaf', color: 'green' },
  });
  await saveProject(d, new Set(), { name: 'Weather', folder: '/work/known' });
  expect(last('project/create')).toEqual({ name: 'Weather', roots: [{ path: '/work/known' }] });
  for (const [sent, why] of [
    [{ name: 'x', folder: '/etc' }, /folder/],
    [{ name: 'x' }, /name and a folder/],
    [{ name: 'x', folder: '/picked', roots: [] }, /not roots/],
    [{ name: 5, folder: '/picked' }, /text/],
  ] as const) {
    await expect(saveProject(d, new Set(['/picked']), sent)).rejects.toThrow(why);
  }
});

it('changes only what was sent, and keeps what other clients put there', async () => {
  const { d, last } = deps();
  await saveProject(d, new Set(), { id: 'p', instructions: '' });
  expect(last('project/update')).toEqual({ projectId: 'p', instructions: '' });
  await saveProject(d, new Set(), { id: 'p', color: 'red' });
  expect(last('project/update')).toEqual({ projectId: 'p', metadata: { icon: 'cloud', color: 'red', other: 'x' } });
  await saveProject(d, new Set(), { id: 'p', openToOthers: false });
  expect(last('project/update')).toEqual({ projectId: 'p', openToOthers: false });
  await expect(saveProject(d, new Set(), { id: 'p', openToOthers: 'no' })).rejects.toThrow(/open to others or not/);
  // Another main folder; one it had already isn't there twice.
  await saveProject(d, new Set(['/picked']), { id: 'p', folder: '/picked' });
  expect(last('project/update')).toEqual({ projectId: 'p', roots: [{ path: '/picked' }, { path: '/work/docs' }] });
  await saveProject(d, new Set(), { id: 'p', folder: '/work/docs' });
  expect(last('project/update')).toEqual({ projectId: 'p', roots: [{ path: '/work/docs' }] });
});

it('removes a project once the user confirmed it', async () => {
  const no = deps(false);
  expect(await deleteProject(no.d, 'p')).toBe(false);
  expect(no.last('project/delete')).toBeUndefined();
  const yes = deps();
  expect(await deleteProject(yes.d, 'p')).toBe(true);
  expect(yes.asked).toEqual(['Weather']);
  expect(yes.last('project/delete')).toEqual({ projectId: 'p' });
});

it('starts a thread in a project’s folder that has none yet', async () => {
  const { d, last } = deps();
  await startThread(d as unknown as ThreadActionDeps, new Set(), { folder: '/work/app', project: 'p' });
  expect(last('thread/start')).toEqual({ cwd: '/work/app', projectId: 'p' });
  await expect(startThread(d as unknown as ThreadActionDeps, new Set(), { folder: '/work/app', project: 1 })).rejects.toThrow(/project id/);
});
