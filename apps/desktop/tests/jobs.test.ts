// Scheduled jobs in the window: the store kept by the server's notices, a
// job's next run in words, and what a card says and offers.
import { describe, expect, it } from 'vitest';
import type { Job, JobRun } from '../src/protocol/types.gen';
import { cardState } from '../src/renderer/JobCard';
import { changes } from '../src/renderer/JobDialog';
import { isNew, type Jobs, monthText, nextRunSentence, nextRunText, runText, scheduleText, tokensText, withJobs, withoutPasteMarks } from '../src/renderer/jobs';
import { newSchedule, scheduleForm, scheduleOf } from '../src/renderer/schedules';

const NOW = new Date(2026, 11, 26, 14, 10);
const at = (...parts: [number, number, number, number, number]) => new Date(...parts).getTime() / 1000;

function job(over: Partial<Job> = {}): Job {
  return {
    id: 'j',
    name: 'Check my pull requests',
    prompt: 'List them.',
    schedule: { type: 'cron', expression: '0 9 * * 1-5' },
    scheduleText: 'Weekdays at 9:00 AM',
    status: 'active',
    nextRunAt: at(2026, 11, 28, 9, 0),
    cwd: '/work/koda',
    mode: 'auto',
    modelProvider: 'anthropic',
    model: 'claude-opus',
    createdAt: 1,
    updatedAt: 1,
    ...over,
  };
}

const jobs = (...all: Job[]): NonNullable<Jobs> => new Map(all.map((j) => [j.id, j]));

function run(over: Partial<JobRun> = {}): JobRun {
  const due = at(2026, 11, 26, 8, 30);
  return { id: 'r', jobId: 'j', dueAt: due, startedAt: due + 5, endedAt: due + 60, status: 'completed', threadId: 't', needsUser: false, tokens: 10, ...over };
}

describe('the jobs', () => {
  it('follow what the server says of them', () => {
    const paused = job({ status: 'paused' });
    const later = run({ id: 'r2', dueAt: run().dueAt + 60 });
    const ended = run({ summary: 'It passes.' });
    const message = (method: string, params: object) => ({ jsonrpc: '2.0' as const, method, params });
    const before = { jobs: jobs(job(), job({ id: 'gone' })), runs: new Map([['j', [run({ status: 'running', endedAt: undefined })]], ['gone', [run()]]]) };
    const batch = [
      message('job/updated', { job: paused }),
      message('job/deleted', { jobId: 'gone' }),
      message('job/run/updated', { run: later }),
      message('job/run/updated', { run: ended }),
    ];
    // The latest run first, each as said last.
    expect(withJobs(before, batch)).toEqual({ jobs: jobs(paused), runs: new Map([['j', [later, ended]]]) });
    // Not listed yet: one of them isn't all.
    expect(withJobs(null, batch)).toBeNull();
    expect(withJobs(before, [])).toBe(before);
  });

  it('show what was pasted when they were asked for, without its marks', () => {
    const asked = 'Set this up: <reference type="pasted" chars="11">\nEvery\nhour.\n</reference> Thanks.';
    expect(withoutPasteMarks(asked)).toBe('Set this up: Every\nhour. Thanks.');
  });

  it('say when they run next, as far off as it is', () => {
    for (const [when, text] of [
      [at(2026, 11, 26, 14, 20), '2:20 PM'],
      [at(2026, 11, 27, 9, 0), 'Sunday, 9:00 AM'],
      [at(2027, 0, 1, 9, 0), 'Friday, 9:00 AM'],
      [at(2027, 0, 2, 9, 0), 'January 2, 2027, 9:00 AM'],
    ] as const) {
      expect(nextRunText(when, NOW)).toBe(text);
    }
    expect(nextRunSentence(at(2026, 11, 26, 14, 20), NOW)).toBe('today at 2:20 PM');
    expect(nextRunSentence(at(2026, 11, 27, 8, 30), NOW)).toBe('tomorrow at 8:30 AM');
    expect(nextRunSentence(at(2026, 11, 29, 8, 30), NOW)).toBe('Tuesday at 8:30 AM');
    // Across the spring change, midnight to midnight is 23 hours.
    expect(nextRunText(at(2026, 2, 14, 9, 0), new Date(2026, 2, 7, 23, 0))).toBe('March 14, 9:00 AM');
  });
});

describe('a job card', () => {
  it('offers to take back what still stands', () => {
    const made = job();
    const changed = job({ schedule: { type: 'cron', expression: '30 8 * * 1-4' }, scheduleText: 'Monday to Thursday at 8:30 AM', updatedAt: 1 });
    // Within the same second; that it ran since is no change.
    const later = job({ prompt: 'Look again.', updatedAt: 1 });
    const ran = job({ nextRunAt: 99, updatedAt: 9 });
    const watch = job({ threadId: 't', until: 'the build passes', scheduleText: 'Every 10 minutes' });
    expect(scheduleText(watch)).toBe('Every 10 minutes, until the build passes');
    const next = 'Next run: Monday, 9:00 AM';
    for (const [change, now, expected] of [
      [{ after: made }, jobs(made), { was: null, state: next, button: 'Undo' }],
      [{ after: ran }, jobs(made), { was: null, state: next, button: 'Undo' }],
      // One that comes back to the thread goes on until it is stopped.
      [{ after: watch }, jobs(watch), { was: null, state: next, button: 'Stop' }],
      // Changed since: a later card says how it stands; removing it takes it back all the same.
      [{ after: made }, jobs(changed), { was: null, state: null, button: 'Undo' }],
      [{ before: made, after: changed }, jobs(changed), { was: 'Weekdays at 9:00 AM', state: next, button: 'Undo' }],
      [{ before: made, after: changed }, jobs(later), { was: 'Weekdays at 9:00 AM', state: null, button: null }],
      [{ after: made }, jobs(), { was: null, state: 'Removed since', button: null }],
      [{ before: made }, jobs(), { was: null, state: 'Removed', button: 'Undo' }],
      // Without the list nothing is known to be there.
      [{ after: made }, null, { was: null, state: next, button: null }],
      [
        { before: made, after: job({ status: 'paused', nextRunAt: undefined }) },
        jobs(job({ status: 'paused', nextRunAt: undefined })),
        { was: null, state: 'Paused', button: 'Undo' },
      ],
    ] as const) {
      expect(cardState(change, now, NOW)).toEqual(expected);
    }
  });
});

describe('a run', () => {
  it('says how it ended, and why', () => {
    const started = run().dueAt;
    for (const [over, title, detail] of [
      [{ needsUser: true, endedAt: undefined, status: 'running' }, 'Waiting for you', 'Today, 8:30 AM · It has a question'],
      [{ needsUser: true, summary: 'Left out a push' }, 'Waiting for you', 'Today, 8:30 AM · Left out a push'],
      [{ summary: '2 pull requests need you' }, '2 pull requests need you', 'Today, 8:30 AM'],
      [{ quiet: true, summary: 'All merged' }, 'Nothing needed you', 'Today, 8:30 AM · All merged'],
      [{ quiet: true, startedAt: started + 9720 }, 'Nothing needed you', 'Today, 11:12 AM · Ran late, was due 8:30 AM'],
      [{ quiet: true, dueAt: started - 86_400 }, 'Nothing needed you', 'Today, 8:30 AM · Ran late, was due Yesterday, 8:30 AM'],
      [{ status: 'skipped', startedAt: undefined, reason: 'The run before it was still going.' }, 'Skipped', 'Today, 8:30 AM · The run before it was still going.'],
      [{ status: 'failed', reason: 'No answer from the model' }, 'Failed', 'Today, 8:30 AM · No answer from the model'],
      [{ status: 'running', endedAt: undefined }, 'Running', 'Today, 8:30 AM'],
    ] as Array<[Partial<JobRun>, string, string]>) {
      expect(runText(run(over), NOW)).toMatchObject({ title, detail });
    }
  });

  it('is new until its thread or its job’s page was looked at, if there is something to look at', () => {
    const ended = run().endedAt!;
    expect(isNew(run(), 0, 0)).toBe(true);
    expect(isNew(run(), ended + 1, 0)).toBe(false);
    expect(isNew(run(), 0, ended + 1)).toBe(false);
    expect(isNew(run({ status: 'failed' }), ended - 100, 0)).toBe(true);
    expect(isNew(run({ quiet: true }), 0, 0)).toBe(false);
    expect(isNew(run({ status: 'skipped' }), 0, 0)).toBe(false);
  });

  it('counts for its month', () => {
    const before = run({ id: 'b', startedAt: at(2026, 10, 30, 9, 0), dueAt: at(2026, 10, 30, 9, 0), tokens: 5000 });
    const skipped = run({ id: 's', startedAt: undefined, status: 'skipped', tokens: 0 });
    const these = [run({ tokens: 409_600 }), run({ id: '2', tokens: 400 }), skipped];
    expect(monthText([...these, before], 100, NOW)).toBe('2 runs this month, 410k tokens');
    expect(monthText([run()], 100, NOW)).toBe('1 run this month, 10 tokens');
    // More than were listed.
    expect(monthText(these, 3, NOW)).toBe('Over 2 runs this month, over 410k tokens');
    expect(tokensText(1_250_000)).toBe('1.3M');
  });
});

describe('a schedule in the form', () => {
  it('comes back as it was, by name where it has one', () => {
    for (const [expression, repeat] of [
      ['30 8 * * *', 'daily'],
      ['0 9 * * 1-5', 'weekdays'],
      ['30 8 * * 1,2,3,4', 'days'],
      ['15 * * * *', 'hourly'],
      ['*/10 * * * *', 'minutes'],
      // Not a step that divides the hour, or more than one time a day: as written.
      ['*/25 * * * *', 'cron'],
      ['0 9,17 * * *', 'cron'],
      ['0 9 1 * *', 'cron'],
    ] as const) {
      const form = scheduleForm({ type: 'cron', expression }, NOW);
      expect(form.repeat, expression).toBe(repeat);
      expect(scheduleOf(form)).toEqual({ type: 'cron', expression });
    }
    expect(scheduleForm({ type: 'cron', expression: '30 8 * * 1-4' })).toMatchObject({ repeat: 'days', days: [1, 2, 3, 4], time: '08:30' });
    const once = { type: 'once' as const, runAt: at(2026, 11, 29, 15, 0) };
    expect(scheduleOf(scheduleForm(once, NOW))).toEqual(once);
  });

  it('says what is missing', () => {
    const form = newSchedule(NOW);
    expect(scheduleOf(form)).toEqual({ type: 'cron', expression: '0 9 * * 1-5' });
    expect(scheduleOf({ ...form, repeat: 'once' })).toEqual({ type: 'once', runAt: at(2026, 11, 27, 9, 0) });
    expect(scheduleOf({ ...form, repeat: 'days', days: [] })).toMatch(/at least one day/);
    expect(scheduleOf({ ...form, time: '' })).toMatch(/time/);
    expect(scheduleOf({ ...form, repeat: 'cron', cron: ' ' })).toMatch(/cron/);
  });
});

describe('the form', () => {
  const now = { name: 'Check my pull requests', prompt: 'Look.', until: '', schedule: { type: 'cron', expression: '30 8 * * 1,2,3,4' } as const };
  const with_ = { cwd: '/work/koda', mode: 'auto' as const, modelProvider: 'anthropic', model: 'claude-opus', effort: undefined };
  const stored = job({ name: now.name, prompt: now.prompt, cwd: '/work/koda', mode: 'auto', schedule: { type: 'cron', expression: '30 8 * * 1-4' } });

  it('sends only what was changed in it', () => {
    // The same days in other words are the same schedule.
    expect(changes(stored, { ...now, runsWith: with_ })).toBeNull();
    expect(changes(stored, { ...now, name: 'Look' })).toEqual({ id: stored.id, name: 'Look' });
    const daily = { type: 'cron', expression: '30 8 * * *' } as const;
    expect(changes(stored, { ...now, schedule: daily })).toEqual({ id: stored.id, schedule: daily });
    expect(changes(stored, { ...now, runsWith: { ...with_, mode: 'plan' } })).toEqual({ id: stored.id, runsWith: { mode: 'plan' } });
    expect(changes(stored, { ...now, runsWith: { ...with_, effort: 'high' } })).toEqual({ id: stored.id, runsWith: { model: 'claude-opus', effort: 'high' } });
  });
});
