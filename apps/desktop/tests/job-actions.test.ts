// Scheduled jobs in the main process: what the form may send, what counts as
// the user's words, and what is notified of a run.
import { describe, expect, it } from 'vitest';
import { JobNotices } from '../src/main/job-notices';
import { deleteJob, type JobActionDeps, saveJob } from '../src/main/jobs';
import { canStartAtLogin, startAtLogin } from '../src/main/login-start';
import type { JobRun } from '../src/protocol/types.gen';

const WITH = { cwd: '/work/koda', modelProvider: 'anthropic', model: 'claude-opus' };
const FORM = { name: 'Watch', prompt: 'Look at the build.', schedule: { type: 'cron', expression: '0 9 * * *' }, until: '', runsWith: WITH };

function deps(stored: object = {}, over: { yes?: boolean } = {}) {
  const sent: Array<[string, unknown]> = [];
  const asked: string[] = [];
  const d: JobActionDeps = {
    request: async (method, params) => {
      sent.push([method, params]);
      if (method === 'job/read') return { job: stored };
      if (method === 'modelProvider/list') return { data: [{ id: 'anthropic' }, { id: 'openai' }] };
      if (method === 'thread/list') return { data: (params as { cwd: string }).cwd === '/work/koda' ? [{}] : [] };
      return { job: { id: 'j' } };
    },
    confirmDeleteJob: async (label) => (asked.push(label), over.yes ?? true),
  };
  const last = (method: string) => sent.findLast(([m]) => m === method)?.[1];
  return { d, asked, last };
}

describe('saving a job', () => {
  it('makes one with the instructions as the user’s own words', async () => {
    const { d, asked, last } = deps();
    await saveJob(d, new Set(), FORM);
    expect(last('job/create')).toEqual({ name: 'Watch', prompt: 'Look at the build.', until: '', schedule: FORM.schedule, request: 'Look at the build.', ...WITH });
    // Threads start in Auto here anyway.
    expect(asked).toEqual([]);
  });

  it('changes only what was sent, and checks the folder and the provider of that', async () => {
    const stored = { ...WITH, id: 'j', name: 'Watch', prompt: 'Look.', effort: 'high' };
    const { d, last } = deps(stored);
    await saveJob(d, new Set(), { id: 'j', name: 'Look' });
    expect(last('job/update')).toEqual({ jobId: 'j', name: 'Look' });
    await saveJob(d, new Set(), { id: 'j', runsWith: { cwd: '/work/koda' } });
    expect(last('job/update')).toEqual({ jobId: 'j', runsWith: { ...WITH, effort: 'high' } });
    // Another model doesn't take the effort of the one before.
    await saveJob(d, new Set(), { id: 'j', runsWith: { model: 'claude-haiku' } });
    expect(last('job/update')).toEqual({ jobId: 'j', runsWith: { ...WITH, model: 'claude-haiku' } });
    await expect(saveJob(d, new Set(), { id: 'j', runsWith: { cwd: '/etc' } })).rejects.toThrow(/folder/);
    await expect(saveJob(d, new Set(), { id: 'j', runsWith: { modelProvider: 'made-up' } })).rejects.toThrow(/provider/);
    const back = deps({ ...stored, threadId: 't' });
    await expect(saveJob(back.d, new Set(), { id: 'j', runsWith: { model: 'm' } })).rejects.toThrow(/thread/);
  });

  it('keeps what the user said when they asked, unless the instructions were theirs', async () => {
    const asked = deps({ ...WITH, id: 'j', prompt: 'List them.', request: 'check my pull requests' });
    await saveJob(asked.d, new Set(), { ...FORM, id: 'j' });
    expect(asked.last('job/update')).not.toHaveProperty('request');
    const written = deps({ ...WITH, id: 'j', prompt: 'List them.', request: 'List them.' });
    await saveJob(written.d, new Set(), { ...FORM, id: 'j' });
    expect(written.last('job/update')).toMatchObject({ jobId: 'j', request: 'Look at the build.', runsWith: WITH });
  });

  it('refuses a folder nobody picked, a provider nobody has, and anything else', async () => {
    const elsewhere = { ...FORM, runsWith: { ...WITH, cwd: '/etc' } };
    await expect(saveJob(deps().d, new Set(), elsewhere)).rejects.toThrow(/folder/);
    await saveJob(deps().d, new Set(['/etc']), elsewhere);
    for (const [bad, why] of [
      [{ ...FORM, runsWith: { ...WITH, modelProvider: 'made-up' } }, /provider/],
      [{ ...FORM, runsWith: { ...WITH, baseUrl: 'http://x' } }, /folder, a provider/],
      [{ ...FORM, request: 'push' }, /takes/],
      [{ ...FORM, schedule: { type: 'cron' } }, /schedule/],
      // Its runs are in Auto: there is no mode to choose.
      [{ ...FORM, runsWith: { ...WITH, mode: 'plan' } }, /folder, a provider/],
    ] as const) {
      await expect(saveJob(deps().d, new Set(), bad)).rejects.toThrow(why);
    }
  });

  it('removes one only once that is confirmed', async () => {
    const no = deps({ name: 'Watch' }, { yes: false });
    expect(await deleteJob(no.d, 'j')).toBe(false);
    expect(no.last('job/delete')).toBeUndefined();
    const yes = deps({ name: 'Watch' });
    expect(await deleteJob(yes.d, 'j')).toBe(true);
    expect(yes.asked).toEqual(['Watch']);
    expect(yes.last('job/delete')).toEqual({ jobId: 'j' });
  });
});

describe('what is notified of a run', () => {
  const run = (over: Partial<JobRun>) => ({
    method: 'job/run/updated',
    params: { run: { id: 'r', jobId: 'j', dueAt: 1, status: 'running', needsUser: false, tokens: 0, threadId: 't', ...over } },
  });

  it('is that it needs the user, has something to tell or failed', () => {
    const over = { endedAt: 9 };
    for (const [steps, expected] of [
      [[run({}), run({ needsUser: true })], [null, 'It waits for your answer.']],
      // Said once, and nothing more once they came.
      [[run({ needsUser: true }), run({ needsUser: true, ...over }), run({ status: 'completed', summary: 'Pushed', ...over })], ['It waits for your answer.', null, null]],
      [[run({ status: 'completed', needsUser: true, summary: 'Left out a push', ...over })], ['Left out a push']],
      [[run({ status: 'completed', summary: 'It passes', ...over })], ['It passes']],
      [[run({ status: 'completed', quiet: true, ...over })], [null]],
      [[run({ status: 'failed', reason: 'No answer', ...over })], ['Failed: No answer']],
      // Told once as failed, also when what it left out is allowed after.
      [[run({ status: 'failed', reason: 'No answer', needsUser: true, ...over }), run({ status: 'failed', reason: 'No answer', ...over })], ['Failed: No answer', null]],
      // It had a question, and then left something out.
      [[run({ needsUser: true }), run({}), run({ status: 'completed', needsUser: true, summary: 'Left out a push', ...over })], ['It waits for your answer.', null, 'Left out a push']],
      [[run({ status: 'skipped', reason: 'Still going', ...over })], [null]],
      [[{ method: 'turn/completed', params: {} }], [null]],
    ] as const) {
      const notices = new JobNotices();
      expect(steps.map((step) => notices.notice(step)?.body ?? null)).toEqual(expected);
    }
  });

  it('is told of the run alone while it goes on in a thread', () => {
    const notices = new JobNotices();
    notices.notice(run({}));
    expect(notices.runsIn('t')).toBe(true);
    expect(notices.runsIn('u')).toBe(false);
    notices.notice(run({ status: 'completed', endedAt: 9 }));
    expect(notices.runsIn('t')).toBe(false);
    // Its end may have come while there was no connection.
    notices.notice(run({}));
    notices.forget();
    expect(notices.runsIn('t')).toBe(false);
  });
});

describe('starting at login', () => {
  it('is for a Mac with a koda and no such service', async () => {
    const mac = { platform: 'darwin' as const, env: { HOME: '/nobody' }, koda: '/bin/koda' };
    expect(canStartAtLogin(mac)).toBe(true);
    expect(canStartAtLogin({ ...mac, koda: null })).toBe(false);
    expect(canStartAtLogin({ ...mac, platform: 'linux' })).toBe(false);
    await expect(startAtLogin({ ...mac, koda: null })).rejects.toThrow();
  });
});
