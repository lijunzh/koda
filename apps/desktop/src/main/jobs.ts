// What the page asks of the scheduled jobs that the main process carries out,
// as it does for threads (`threads.ts`). A job runs by itself later, so what it
// may do is settled here: its folder is one the user picked or one that has a
// thread, and its provider one the server lists. It works in Auto, which the
// form says. Removing a job asks first.
import type { Job, JobReadResponse, JobRunsWith, JobSchedule } from '../protocol/types.gen';
import { allowedFolder, type PickedFolders, type ThreadActionDeps } from './threads';

export interface JobActionDeps extends Pick<ThreadActionDeps, 'request'> {
  /** Whether the user confirmed removing the job called `name`. */
  confirmDeleteJob(name: string): Promise<boolean>;
}

const FIELDS = ['id', 'name', 'prompt', 'schedule', 'until', 'runsWith'];
const RUNS_WITH = ['cwd', 'modelProvider', 'model', 'effort'];

const strings = (o: Record<string, unknown>, keys: readonly string[]) => keys.every((key) => typeof o[key] === 'string');

function schedule(sent: unknown): JobSchedule {
  const s = (sent ?? {}) as Record<string, unknown>;
  if (s.type === 'cron' && typeof s.expression === 'string') return { type: 'cron', expression: s.expression };
  if (s.type === 'once' && typeof s.runAt === 'number' && Number.isSafeInteger(s.runAt)) return { type: 'once', runAt: s.runAt };
  throw new Error('refused: a schedule is a cron expression or a time');
}

/** What the runs work with, checked against `before`, the job as it is, which has what isn't sent. */
async function runsWith(deps: JobActionDeps, picked: PickedFolders, sent: unknown, before?: Job): Promise<JobRunsWith> {
  const kept = before && {
    cwd: before.cwd,
    modelProvider: before.modelProvider,
    model: before.model,
    ...(before.effort ? { effort: before.effort } : {}),
  };
  const given = (sent ?? {}) as Record<string, unknown>;
  // The effort is a model's: another starts with its own.
  if (given.model !== undefined && kept) delete kept.effort;
  const w: Record<string, unknown> = { ...kept, ...given };
  const extra = Object.keys(w).filter((key) => !RUNS_WITH.includes(key));
  if (extra.length || !strings(w, ['cwd', 'modelProvider', 'model'])) throw new Error('refused: a folder, a provider and a model');
  if (w.effort != null && typeof w.effort !== 'string') throw new Error('refused: an effort');
  if (w.cwd !== before?.cwd) await allowedFolder(deps, picked, w.cwd);
  if (w.modelProvider !== before?.modelProvider) {
    const listed = (await deps.request('modelProvider/list', {})) as { data?: Array<{ id: string }> };
    if (!listed.data?.some((p) => p.id === w.modelProvider)) throw new Error('refused: a provider the server lists');
  }
  return {
    cwd: w.cwd as string,
    modelProvider: w.modelProvider as string,
    model: w.model as string,
    ...(w.effort ? { effort: w.effort } : {}),
  };
}

/**
 * Make a job from the form, or change job `id`. A new one's instructions are
 * the user's own words, which its runs' commands are checked against, and so
 * are new instructions of a job they wrote. Those of a job the model made are
 * the model's, also with a word of the user's in them: what they said when they
 * asked for it stays what counts.
 */
export async function saveJob(deps: JobActionDeps, picked: PickedFolders, sent: unknown): Promise<Job> {
  const o = (sent ?? {}) as Record<string, unknown>;
  const extra = Object.keys(o).filter((key) => !FIELDS.includes(key));
  if (extra.length) throw new Error(`refused: a job takes ${FIELDS.join(', ')}, not ${extra.join(', ')}`);
  const isNew = o.id === undefined;
  if (!isNew && typeof o.id !== 'string') throw new Error('refused: a job id');
  // Of a job there is, only what changes is sent: the rest may have been changed elsewhere.
  const texts = ['name', 'prompt', 'until'].filter((key) => isNew || o[key] !== undefined);
  if (!strings(o, texts)) throw new Error('refused: a name, instructions and an end');
  const { name, prompt, until } = o as { name?: string; prompt?: string; until?: string };
  const when = isNew || o.schedule !== undefined ? { schedule: schedule(o.schedule) } : {};
  const before = isNew ? undefined : ((await deps.request('job/read', { jobId: o.id })) as JobReadResponse).job;
  if (before?.threadId && o.runsWith !== undefined) throw new Error('refused: it runs with its thread’s folder, mode and model');
  const works = isNew || o.runsWith !== undefined ? await runsWith(deps, picked, o.runsWith, before) : undefined;
  if (!before) {
    const params = { name, prompt, until, ...when, request: prompt, ...works };
    return ((await deps.request('job/create', params)) as { job: Job }).job;
  }
  const own = prompt !== undefined && before.request === before.prompt && prompt !== before.prompt;
  const params = {
    jobId: before.id,
    ...(name === undefined ? {} : { name }),
    ...(prompt === undefined ? {} : { prompt }),
    ...(until === undefined ? {} : { until }),
    ...when,
    ...(own ? { request: prompt } : {}),
    ...(works ? { runsWith: works } : {}),
  };
  return ((await deps.request('job/update', params)) as { job: Job }).job;
}

/** Remove job `id`, once the user confirmed it; whether it was. */
export async function deleteJob(deps: JobActionDeps, id: unknown): Promise<boolean> {
  if (typeof id !== 'string' || !id) throw new Error('refused: a job id');
  const { job } = (await deps.request('job/read', { jobId: id })) as JobReadResponse;
  if (!(await deps.confirmDeleteJob(job.name))) return false;
  await deps.request('job/delete', { jobId: id });
  return true;
}
