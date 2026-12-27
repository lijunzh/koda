// Scheduled jobs in the window: the store kept by the server's notices, a
// job's next run in words, and what a card says and offers.
import { describe, expect, it } from 'vitest';
import type { Job } from '../src/protocol/types.gen';
import { cardState } from '../src/renderer/JobCard';
import { type Jobs, nextRunText, scheduleText, withJobs } from '../src/renderer/jobs';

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

const jobs = (...all: Job[]): Jobs => new Map(all.map((j) => [j.id, j]));

describe('the jobs', () => {
  it('follow what the server says of them', () => {
    const paused = job({ status: 'paused' });
    const batch = [
      { jsonrpc: '2.0' as const, method: 'job/updated', params: { job: paused } },
      { jsonrpc: '2.0' as const, method: 'job/deleted', params: { jobId: 'gone' } },
    ];
    expect(withJobs(jobs(job(), job({ id: 'gone' })), batch)).toEqual(jobs(paused));
    // Not listed yet: one of them isn't all.
    expect(withJobs(null, batch)).toBeNull();
    const known = jobs(job());
    expect(withJobs(known, [])).toBe(known);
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
