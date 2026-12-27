// The scheduled jobs, as Claude Code's desktop app lists its scheduled tasks
// and Codex's its Scheduled page: the active ones, then the paused, each with
// its schedule, where it runs and what it does, and a mark on one that needs
// the user or has something new.
import { useEffect, useState } from 'react';
import type { Job } from '../protocol/types.gen';
import { call } from './bridge';
import { ClockIcon, CloseIcon, MoreIcon } from './Icons';
import { JobDialog } from './JobDialog';
import { type JobsState, needsUser, newRuns, reason, scheduleText, useJobsState } from './jobs';
import { type Entry, MenuButton } from './Menu';
import { folderName, type ThreadsState, title } from './threads';

/** What a job can be asked from a menu; `onError` says what went wrong. */
export function jobEntries(job: Job, onError: (message: string | null) => void): Entry[] {
  const run = (doing: Promise<unknown>) => {
    onError(null);
    doing.catch((e: unknown) => onError(reason(e)));
  };
  return [
    { type: 'item', id: 'run', label: 'Run now', onPick: () => run(call('job/run', { jobId: job.id })) },
    ...(job.status === 'finished'
      ? []
      : [
          {
            type: 'item',
            id: 'pause',
            label: job.status === 'active' ? 'Pause' : 'Resume',
            onPick: () => run(call('job/update', { jobId: job.id, status: job.status === 'active' ? 'paused' : 'active' })),
          } as Entry,
        ]),
    { type: 'separator' },
    { type: 'item', id: 'delete', label: 'Delete', danger: true, onPick: () => run(window.koda.deleteJob(job.id)) },
  ];
}

/** Where a job's runs go, in a few words. */
export function placeText(job: Job, threads: ThreadsState): string {
  if (!job.threadId) return folderName(job.cwd);
  const thread = threads.byId.get(job.threadId);
  return thread ? `in ${title(thread)}` : 'in one thread';
}

/** "needs you", or a dot for something new. */
export function JobMark({ job, state }: { job: Job; state: JobsState }) {
  const runs = state.runs.get(job.id) ?? [];
  if (runs.some((run) => needsUser(run))) return <span className="badge needs-you">needs you</span>;
  if (newRuns(job, runs).size) return <span className="mark unread" role="img" aria-label="new result" title="New since you last looked" />;
  return null;
}

function JobRow({ job, state, threads, onOpen, onError }: { job: Job; state: JobsState; threads: ThreadsState; onOpen(): void; onError(message: string | null): void }) {
  return (
    <li className={job.status === 'active' ? 'job-row' : 'job-row off'} data-testid="job-row">
      <button className="job-row-main" onClick={onOpen}>
        <strong>{job.name}</strong>
        <span className="meta">{[scheduleText(job), placeText(job, threads), job.description].filter(Boolean).join(' · ')}</span>
      </button>
      <JobMark job={job} state={state} />
      <MenuButton label={`Actions for ${job.name}`} entries={jobEntries(job, onError)} className="icon-button" right>
        <MoreIcon />
      </MenuButton>
    </li>
  );
}

const OFFER_KEY = 'koda.loginOffer';

/** The offer to start Koda's server at login, made until it is answered. */
function LoginOffer() {
  const [offered, setOffered] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (window.localStorage.getItem(OFFER_KEY)) return;
    void window.koda.canStartAtLogin().then(setOffered, () => {});
  }, []);
  if (!offered) return null;
  const answer = (doing: Promise<void>) =>
    doing.then(
      () => {
        window.localStorage.setItem(OFFER_KEY, 'answered');
        setOffered(false);
      },
      (e: unknown) => setError(reason(e)),
    );
  return (
    <div className="login-offer" data-testid="login-offer">
      <div>
        <strong>Start Koda when you log in?</strong>
        <span className="meta">Otherwise, after a restart, jobs wait until you open Koda.</span>
        {error && <span className="problem">{error}</span>}
      </div>
      <button className="link" onClick={() => void answer(Promise.resolve())}>
        Not now
      </button>
      <button className="primary" onClick={() => void answer(window.koda.startAtLogin())}>
        Start at login
      </button>
    </div>
  );
}

export function ScheduledPage({ threads, onOpenJob, onClose }: { threads: ThreadsState; onOpenJob(id: string): void; onClose?(): void }) {
  const state = useJobsState();
  const [making, setMaking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const jobs = [...(state?.jobs.values() ?? [])];
  const sections: Array<[string, Job[]]> = [
    ['Active', jobs.filter((job) => job.status === 'active')],
    ['Paused', jobs.filter((job) => job.status === 'paused')],
    ['Finished', jobs.filter((job) => job.status === 'finished')],
  ];
  return (
    <main className="thread-view" data-testid="scheduled-page">
      <header className="page-header">
        <h1>Scheduled</h1>
        <button className="primary" onClick={() => setMaking(true)}>
          New job
        </button>
        {onClose && (
          <button className="close-pane icon-button" aria-label="Close pane" onClick={onClose}>
            <CloseIcon />
          </button>
        )}
      </header>
      <div className="page-body">
        <div className="page-column">
          {error && <p className="problem">{error}</p>}
          {state && !jobs.length && (
            <div className="jobs-empty">
              <ClockIcon />
              <p>
                Ask Koda in any thread to do something at a time, or again and again: “Every weekday at 9, check my open pull requests.” It
                shows up here.
              </p>
            </div>
          )}
          {state &&
            sections.map(
              ([name, list]) =>
                list.length > 0 && (
                  <section key={name}>
                    <h2>{name}</h2>
                    <ul>
                      {list.map((job) => (
                        <JobRow key={job.id} job={job} state={state} threads={threads} onOpen={() => onOpenJob(job.id)} onError={setError} />
                      ))}
                    </ul>
                  </section>
                ),
            )}
          {jobs.length > 0 && <p className="meta jobs-note">Jobs run with this window closed, but only while this Mac is awake.</p>}
          {jobs.length > 0 && <LoginOffer />}
        </div>
      </div>
      {making && <JobDialog threads={threads} onClose={() => setMaking(false)} onSaved={(job) => onOpenJob(job.id)} />}
    </main>
  );
}
