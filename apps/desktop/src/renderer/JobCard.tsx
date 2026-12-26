// The card a `ScheduleJob` call leaves under the turn: what is scheduled now,
// when it runs next and where, and a button that takes the change back, since a
// job the user asked for is made without asking again. Claude Code's desktop app
// shows its scheduled tasks' calls as a card too, without the button.
import { useState } from 'react';
import type { Job, JobChange } from '../protocol/types.gen';
import { call } from './bridge';
import { ClockIcon } from './Icons';
import { type Jobs, nextRunText, sameJob, scheduleText, useJobs, useModelName, useOpenJob } from './jobs';
import { folderName } from './threads';

/** What the card says and offers, given the job as it is now (`jobs` null: not known). */
export interface CardState {
  /** The schedule before, where it changed. */
  was: string | null;
  /** The line under the schedule. */
  state: string | null;
  /** The button, while there is something to take back. */
  button: 'Undo' | 'Stop' | null;
}

export function cardState(change: JobChange, jobs: Jobs, now?: Date): CardState {
  const { before, after } = change;
  const was = before && after && scheduleText(before) !== scheduleText(after) ? scheduleText(before) : null;
  // Whether it was taken back, the server knows: it refuses a second time.
  if (!after) return { was: null, state: 'Removed', button: jobs ? 'Undo' : null };
  const live = jobs?.get(after.id);
  if (jobs && !live) return { was, state: 'Removed since', button: null };
  const current = live ?? after;
  // Changed again: a later card says how it stands.
  const same = sameJob(current, after);
  const state =
    current.status === 'paused'
      ? 'Paused'
      : current.status === 'finished'
        ? 'Finished'
        : current.nextRunAt != null
          ? `Next run: ${nextRunText(current.nextRunAt, now)}`
          : null;
  // A new job is taken back by removing it, whatever became of it since.
  if (!before) {
    const stops = after.threadId != null && after.schedule.type === 'cron';
    return { was, state: same ? state : null, button: live ? (stops ? 'Stop' : 'Undo') : null };
  }
  return { was, state: same ? state : null, button: live && same ? 'Undo' : null };
}

function Place({ job, threadId }: { job: Job; threadId: string }) {
  const model = useModelName(job.modelProvider, job.model);
  if (job.threadId) return <>{job.threadId === threadId ? 'Comes back to this thread' : 'Comes back to one thread'}</>;
  const mode = job.mode === 'plan' ? 'Plan' : 'Auto';
  return <>{['New thread each run', folderName(job.cwd), mode, model].join(' · ')}</>;
}

export function JobCard({ threadId, itemId, change }: { threadId: string; itemId: string; change: JobChange }) {
  const jobs = useJobs();
  const openJob = useOpenJob();
  const [undoing, setUndoing] = useState(false);
  const [undone, setUndone] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const job = change.after ?? change.before;
  if (!job) return null;
  const { was, state, button } = cardState(change, jobs);

  const undo = async () => {
    setUndoing(true);
    setError(null);
    try {
      await call('job/undo', { threadId, itemId });
      setUndone(true);
    } catch (e) {
      setError((e as Error).message);
    }
    setUndoing(false);
  };

  return (
    <div className="row job-card" data-testid="job-card" role="group" aria-label={`Scheduled job: ${job.name}`}>
      <ClockIcon />
      <div className="job-card-text">
        <strong>{job.name}</strong>
        <span>
          {scheduleText(job)}
          {was && <span className="meta"> (was {was})</span>}
        </span>
        {undone ? <span className="meta">Taken back</span> : state && <span className="meta">{state}</span>}
        <span className="meta">
          <Place job={job} threadId={threadId} />
        </span>
        {error && <span className="problem">{error}</span>}
      </div>
      {jobs?.has(job.id) && <button onClick={() => openJob(job.id)}>Open</button>}
      {button && !undone && (
        <button disabled={undoing} onClick={() => void undo()}>
          {button}
        </button>
      )}
    </div>
  );
}
