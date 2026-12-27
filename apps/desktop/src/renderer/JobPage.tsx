// One scheduled job, as Claude Code's desktop app has a scheduled task's page:
// when it runs next, its runs and how each ended, and beside them what it is
// told to do, when, where and with what. A job that comes back to one thread
// links to that thread in place of a list of runs.
import { type ReactNode, useEffect, useState } from 'react';
import type { Job, JobRun, Thread } from '../protocol/types.gen';
import { call } from './bridge';
import { CloseIcon, MoreIcon } from './Icons';
import { JobDialog } from './JobDialog';
import { type JobsState, monthText, moreRuns, needsUser, newRuns, nextRunSentence, reason, runText, sawJob, scheduleText, useJobsState, useModelName, whenText, withoutPasteMarks } from './jobs';
import { MenuButton } from './Menu';
import { effortName } from './models';
import { useReconnects } from './reconnects';
import { jobEntries } from './ScheduledPage';
import { folderName, type ThreadsState, title } from './threads';

/** How many runs the page asks for. */
const RUNS = 100;

/** The name of thread `id`, also of one the list hasn't loaded; null while that isn't known, or once it is gone. */
function useThreadName(id: string | null | undefined, threads: ThreadsState): { name: string | null; thread: Pick<Thread, 'settings'> | null } {
  const [read, setRead] = useState<Thread | null>(null);
  useEffect(() => {
    let live = true;
    setRead(null);
    if (id) {
      void call('thread/read', { threadId: id }).then(
        (answer) => live && setRead(answer.thread),
        () => {},
      );
    }
    return () => {
      live = false;
    };
  }, [id]);
  const listed = id ? threads.byId.get(id) : undefined;
  return { name: listed ? title(listed) : read ? title(read) : null, thread: read };
}

const modeName = (mode: string | null | undefined) => (mode === 'plan' ? 'Plan' : 'Auto');

function RunsWith({ job, thread }: { job: Job; thread: Thread | null }) {
  const own = thread ?? null;
  const model = useModelName(own?.modelProvider ?? job.modelProvider, own?.model ?? job.model);
  const effort = own ? own.settings?.effort : job.effort;
  const text = `${own ? modeName(own.mode) : 'Auto'} · ${model}${effort ? `, ${effortName(effort)}` : ''}`;
  if (!job.threadId) {
    return (
      <>
        <div>{text}</div>
        <div className="meta">If it needs your approval, the run waits for you or goes on without it.</div>
      </>
    );
  }
  return (
    <>
      <div>The mode and model of its thread</div>
      {own && <div className="meta">Now {text}</div>}
    </>
  );
}

function RunRow({ run, fresh, onOpen }: { run: JobRun; fresh: boolean; onOpen(id: string): void }) {
  const { title: said, tone, detail } = runText(run);
  return (
    <li className="job-run" data-testid="job-run">
      <div>
        <span className={tone ? `run-title ${tone}` : 'run-title'}>
          {said}
          {fresh && <span className="mark unread" role="img" aria-label="new result" title="New since you last looked" />}
        </span>
        <span className="meta">{detail}</span>
      </div>
      {run.threadId && <button onClick={() => onOpen(run.threadId!)}>Open</button>}
    </li>
  );
}

function Runs({ job, state, threadName, onOpenThread }: { job: Job; state: JobsState; threadName: string | null; onOpenThread(id: string): void }) {
  const runs = state.runs.get(job.id) ?? [];
  const last = runs.find((run) => run.startedAt != null);
  if (job.threadId) {
    return (
      <>
        <div className="job-thread">
          <div>
            <strong>{threadName ?? 'Its thread'}</strong>
            <span className="meta">Every run comes back to this thread and knows what was said there.</span>
          </div>
          <button onClick={() => onOpenThread(job.threadId!)}>Open thread</button>
        </div>
        {last && (
          <p className="meta" data-testid="last-run">
            Last run: {[whenText(last.startedAt!), needsUser(last) ? 'waiting for you' : (last.reason ?? last.summary)].filter(Boolean).join(' · ')}
          </p>
        )}
      </>
    );
  }
  if (!runs.length) return <p className="meta">It hasn’t run yet.</p>;
  const fresh = newRuns(job, runs);
  return (
    <ul>
      {runs.map((run) => (
        <RunRow key={run.id} run={run} fresh={fresh.has(run.id)} onOpen={onOpenThread} />
      ))}
    </ul>
  );
}

function Fact({ name, children }: { name: string; children: ReactNode }) {
  return (
    <section>
      <h2>{name}</h2>
      {children}
    </section>
  );
}

/** What stands under the title. */
function stateText(job: Job): string {
  if (job.status === 'paused') return job.pausedBecause ? `Paused. ${job.pausedBecause}` : 'Paused';
  if (job.status === 'finished') return 'Finished';
  return job.nextRunAt == null ? '' : `Next run ${nextRunSentence(job.nextRunAt)}`;
}

interface Props {
  id: string;
  threads: ThreadsState;
  onList(): void;
  onOpenThread(id: string): void;
  onClose?(): void;
}

export function JobPage({ id, threads, onList, onOpenThread, onClose }: Props) {
  const state = useJobsState();
  const job = state?.jobs.get(id);
  const [editing, setEditing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const listed = state !== null;
  const reconnects = useReconnects();
  useEffect(() => {
    if (listed) void moreRuns(id, RUNS).catch(() => {});
  }, [id, listed, reconnects]);
  // What is new shows until the page is left.
  useEffect(() => () => sawJob(id, null), [id]);
  const its = useThreadName(job?.threadId, threads);
  const maker = useThreadName(job?.createdByThreadId, threads);
  const doing = (what: Promise<unknown>) => {
    setError(null);
    what.catch((e: unknown) => setError(reason(e)));
  };
  const runs = state?.runs.get(id) ?? [];
  const running = runs.some((run) => run.status === 'running' && !run.needsUser);

  return (
    <main className="thread-view" data-testid="job-page">
      <header className="page-header">
        <h1 className="crumbs">
          <button className="link" onClick={onList}>
            Scheduled
          </button>
          <span aria-hidden>/</span>
          <span>{job?.name ?? ''}</span>
        </h1>
        {job && (
          <MenuButton label="Job actions" entries={jobEntries(job, setError).slice(-1)} className="icon-button">
            <MoreIcon />
          </MenuButton>
        )}
        <span className="spacer" />
        {onClose && (
          <button className="close-pane icon-button" aria-label="Close pane" onClick={onClose}>
            <CloseIcon />
          </button>
        )}
      </header>
      <div className="page-body">
        <div className="page-column">
          {error && <p className="problem">{error}</p>}
          {state && !job && <p className="meta">This job was removed. The threads of its runs are under Archived.</p>}
          {state && job && (
            <>
              <div className="job-head">
                <div>
                  <h2 className="job-name">{job.name}</h2>
                  <span className="meta">{stateText(job)}</span>
                </div>
                <button onClick={() => setEditing(true)}>Edit</button>
                <button className="primary" disabled={running} title={running ? 'It is running' : undefined} onClick={() => doing(call('job/run', { jobId: id }))}>
                  Run now
                </button>
                {job.status !== 'finished' && (
                  <>
                    <span className="meta">Active</span>
                    <button
                      className="switch"
                      role="switch"
                      aria-checked={job.status === 'active'}
                      aria-label="Active"
                      onClick={() => doing(call('job/update', { jobId: id, status: job.status === 'active' ? 'paused' : 'active' }))}
                    >
                      <span />
                    </button>
                  </>
                )}
              </div>
              <div className="job-columns">
                <section className="job-runs">
                  <h2>Runs</h2>
                  <Runs job={job} state={state} threadName={its.name} onOpenThread={onOpenThread} />
                </section>
                <aside className="job-facts">
                  <Fact name="Instructions">
                    <div className="job-prompt">{job.prompt}</div>
                    {job.request && job.request !== job.prompt && <div className="meta job-prompt">You asked: “{withoutPasteMarks(job.request)}”</div>}
                  </Fact>
                  <Fact name={job.schedule.type === 'once' ? 'Runs' : 'Repeats'}>{scheduleText(job)}</Fact>
                  {!job.threadId && <Fact name="Runs in">A new thread each time, in {folderName(job.cwd)}</Fact>}
                  <Fact name="Runs with">
                    <RunsWith job={job} thread={its.thread as Thread | null} />
                  </Fact>
                  <Fact name="Notifications">When it needs you, has something to tell you, or fails</Fact>
                  <Fact name="Details">
                    <div>
                      Created {maker.name && job.createdByThreadId && (
                        <>
                          in{' '}
                          {/* A link, not a button: a long name wraps with the line. */}
                          <a
                            href="#"
                            onClick={(e) => {
                              e.preventDefault();
                              onOpenThread(job.createdByThreadId!);
                            }}
                          >
                            {maker.name}
                          </a>
                          ,{' '}
                        </>
                      )}
                      {new Date(job.createdAt * 1000).toLocaleDateString('en-US', { month: 'short', day: 'numeric' })}
                    </div>
                    <div className="meta">{monthText(runs, RUNS)}</div>
                  </Fact>
                </aside>
              </div>
            </>
          )}
        </div>
      </div>
      {editing && job && <JobDialog job={job} threads={threads} onClose={() => setEditing(false)} />}
    </main>
  );
}
